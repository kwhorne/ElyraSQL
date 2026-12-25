//! End-to-end wire-protocol / SQL regression tests.
//!
//! Each test starts a real ElyraSQL server and drives it with the independent
//! `mysql_async` driver, so a regression in the wire layer, the parser, or the
//! executor fails the build.

mod common;

use common::TestServer;
use mysql_async::consts::{ColumnFlags as MySqlColumnFlags, ColumnType as MySqlColumnType};
use mysql_async::prelude::*;

type ColumnMetadata = (
    String,
    String,
    String,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

#[tokio::test]
async fn literals_and_arithmetic() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let one: i64 = c.query_first("SELECT 1").await.unwrap().unwrap();
    assert_eq!(one, 1);

    let two: i64 = c.query_first("SELECT 1 + 1").await.unwrap().unwrap();
    assert_eq!(two, 2);

    let msg: String = c
        .query_first("SELECT 'hei fra ElyraSQL'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(msg, "hei fra ElyraSQL");

    let ver: String = c.query_first("SELECT VERSION()").await.unwrap().unwrap();
    assert!(ver.contains("ElyraSQL"), "version was {ver}");
    assert!(ver.starts_with("8.0.12-"), "version was {ver}");

    drop(c);
}

#[tokio::test]
async fn mysql_dump_literals_remain_exact() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE literal_matrix (
            id INT PRIMARY KEY,
            amount DECIMAL(30,10) NOT NULL,
            payload VARBINARY(16) NOT NULL,
            email VARCHAR(255) NOT NULL
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO literal_matrix VALUES
         (1, -170812946.3720907892, X'00AF10', 'otilia@example.com')",
    )
    .await
    .unwrap();

    let row: (String, Vec<u8>, String) = c
        .query_first("SELECT amount, payload, email FROM literal_matrix WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.0, "-170812946.3720907892");
    assert_eq!(row.1, vec![0x00, 0xaf, 0x10]);
    assert_eq!(row.2, "otilia@example.com");

    let odd_0x: Vec<u8> = c.query_first("SELECT 0xF").await.unwrap().unwrap();
    assert_eq!(odd_0x, vec![0x0f]);
    assert!(c.query_drop("SELECT X'F'").await.is_err());

    assert!(c
        .query_drop("SELECT 17014118346046923173168730371588410572.7 + 0.1")
        .await
        .is_err());
    let still_connected: i64 = c.query_first("SELECT 1").await.unwrap().unwrap();
    assert_eq!(still_connected, 1);
}

#[tokio::test]
async fn result_column_metadata_reports_table_flags_over_text_and_binary_protocols() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE flagprobe (
            id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
            email VARCHAR(50) NOT NULL,
            tenant_id INT NOT NULL,
            handle VARCHAR(50) NOT NULL,
            UNIQUE KEY uq_email (email),
            UNIQUE KEY uq_tenant_handle (tenant_id, handle)
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO flagprobe (email, tenant_id, handle)
         VALUES ('ada@example.test', 7, 'ada')",
    )
    .await
    .unwrap();

    let mut text_result = c
        .query_iter("SELECT id, email, tenant_id, handle FROM flagprobe")
        .await
        .unwrap();
    let text_columns = text_result.columns_ref().to_vec();
    assert_eq!(
        text_columns[0].column_type(),
        MySqlColumnType::MYSQL_TYPE_LONGLONG
    );
    assert_eq!(text_columns[0].column_length(), 20);
    assert_eq!(text_columns[0].decimals(), 0);
    assert!(text_columns[0]
        .flags()
        .contains(MySqlColumnFlags::NOT_NULL_FLAG));
    assert!(text_columns[0]
        .flags()
        .contains(MySqlColumnFlags::PRI_KEY_FLAG));
    assert!(text_columns[0]
        .flags()
        .contains(MySqlColumnFlags::AUTO_INCREMENT_FLAG));
    assert!(text_columns[0]
        .flags()
        .contains(MySqlColumnFlags::UNSIGNED_FLAG));
    assert!(text_columns[1]
        .flags()
        .contains(MySqlColumnFlags::NOT_NULL_FLAG));
    assert!(text_columns[1]
        .flags()
        .contains(MySqlColumnFlags::UNIQUE_KEY_FLAG));
    assert!(!text_columns[2]
        .flags()
        .contains(MySqlColumnFlags::UNIQUE_KEY_FLAG));
    assert!(!text_columns[3]
        .flags()
        .contains(MySqlColumnFlags::UNIQUE_KEY_FLAG));
    // VARCHAR(50) in utf8mb4: MySQL advertises the byte capacity.
    assert_eq!(text_columns[1].column_length(), 50 * 4);
    let text_rows: Vec<(u64, String, i64, String)> = text_result.collect().await.unwrap();
    assert_eq!(text_rows, [(1, "ada@example.test".into(), 7, "ada".into())]);

    let mut binary_result = c
        .exec_iter(
            "SELECT id, email, tenant_id, handle FROM flagprobe WHERE id = ?",
            (1_u64,),
        )
        .await
        .unwrap();
    let binary_columns = binary_result.columns().unwrap().to_vec();
    assert_eq!(binary_columns, text_columns);
    let binary_rows: Vec<(u64, String, i64, String)> = binary_result.collect().await.unwrap();
    assert_eq!(
        binary_rows,
        [(1, "ada@example.test".into(), 7, "ada".into())]
    );
}

#[tokio::test]
async fn temporal_decimal_and_json_result_metadata_uses_native_mysql_types() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE wire_types (
            id INT PRIMARY KEY,
            d DATE NOT NULL,
            dt DATETIME NOT NULL,
            tm TIME NOT NULL,
            amount DECIMAL(16,2) NOT NULL,
            payload JSON NOT NULL
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO wire_types VALUES
         (1, '2026-08-02', '2026-08-02 13:45:30', '12:34:56', 42.50, '{\"ok\":true}')",
    )
    .await
    .unwrap();

    let mut text_result = c
        .query_iter("SELECT d, dt, tm, amount, payload FROM wire_types")
        .await
        .unwrap();
    let text_columns = text_result.columns_ref().to_vec();
    assert_eq!(
        text_columns
            .iter()
            .map(|column| column.column_type())
            .collect::<Vec<_>>(),
        [
            MySqlColumnType::MYSQL_TYPE_DATE,
            MySqlColumnType::MYSQL_TYPE_DATETIME,
            MySqlColumnType::MYSQL_TYPE_TIME,
            MySqlColumnType::MYSQL_TYPE_NEWDECIMAL,
            MySqlColumnType::MYSQL_TYPE_JSON,
        ]
    );
    assert_eq!(
        text_columns
            .iter()
            .map(|column| column.column_length())
            .collect::<Vec<_>>(),
        [10, 19, 10, 18, u32::MAX]
    );
    assert_eq!(
        text_columns
            .iter()
            .map(|column| column.decimals())
            .collect::<Vec<_>>(),
        [0, 0, 0, 2, 0]
    );
    let text_rows: Vec<(String, String, String, String, String)> =
        text_result.collect().await.unwrap();
    assert_eq!(
        text_rows,
        [(
            "2026-08-02".into(),
            "2026-08-02 13:45:30".into(),
            "12:34:56".into(),
            "42.50".into(),
            "{\"ok\": true}".into(),
        )]
    );

    let mut binary_result = c
        .exec_iter(
            "SELECT d, dt, tm, amount, payload FROM wire_types WHERE id = ?",
            (1,),
        )
        .await
        .unwrap();
    let binary_columns = binary_result.columns().unwrap().to_vec();
    assert_eq!(binary_columns, text_columns);
    let binary_rows: Vec<mysql_async::Row> = binary_result.collect().await.unwrap();
    let row = binary_rows.first().unwrap();
    assert!(matches!(
        row.as_ref(0),
        Some(mysql_async::Value::Date(2026, 8, 2, 0, 0, 0, 0))
    ));
    assert!(matches!(
        row.as_ref(1),
        Some(mysql_async::Value::Date(2026, 8, 2, 13, 45, 30, 0))
    ));
    assert!(matches!(
        row.as_ref(2),
        Some(mysql_async::Value::Time(false, 0, 12, 34, 56, 0))
    ));
    assert_eq!(
        row.as_ref(3),
        Some(&mysql_async::Value::Bytes(b"42.50".to_vec()))
    );
    assert_eq!(
        row.as_ref(4),
        Some(&mysql_async::Value::Bytes(b"{\"ok\": true}".to_vec()))
    );
}

#[tokio::test]
async fn ddl_dml_roundtrip() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE users (id INT PRIMARY KEY, name VARCHAR(64), age INT)")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO users (id, name, age) VALUES (1,'Ada',36),(2,'Linus',54),(3,'Grace',85)",
    )
    .await
    .unwrap();

    let count: i64 = c
        .query_first("SELECT COUNT(*) FROM users")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 3);

    let rows: Vec<(i64, String, i64)> = c
        .query("SELECT id, name, age FROM users ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, "Ada".into(), 36),
            (2, "Linus".into(), 54),
            (3, "Grace".into(), 85)
        ]
    );

    c.query_drop("UPDATE users SET age = 37 WHERE id = 1")
        .await
        .unwrap();
    let age: i64 = c
        .query_first("SELECT age FROM users WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(age, 37);

    c.query_drop("DELETE FROM users WHERE id = 3")
        .await
        .unwrap();
    let count: i64 = c
        .query_first("SELECT COUNT(*) FROM users")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 2);
}

#[tokio::test]
async fn explicit_auto_increment_value_is_returned_in_ok_packet() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE ai_explicit (
            id BIGINT NOT NULL AUTO_INCREMENT,
            a VARCHAR(10),
            PRIMARY KEY (id)
        )",
    )
    .await
    .unwrap();

    c.query_drop("INSERT INTO ai_explicit (id, a) VALUES (1697842, 'explicit')")
        .await
        .unwrap();
    assert_eq!(c.last_insert_id(), Some(1_697_842));

    // An explicit value affects the OK packet, but not SQL LAST_INSERT_ID().
    let session_id: u64 = c
        .query_first("SELECT LAST_INSERT_ID()")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session_id, 0);

    c.query_drop("INSERT INTO ai_explicit (a) VALUES ('auto')")
        .await
        .unwrap();
    assert_eq!(c.last_insert_id(), Some(1_697_843));

    // The binary prepared-statement path uses the same statement-local value.
    c.exec_drop(
        "INSERT INTO ai_explicit (id, a) VALUES (?, ?)",
        (1_800_000_u64, "prepared"),
    )
    .await
    .unwrap();
    assert_eq!(c.last_insert_id(), Some(1_800_000));

    c.query_drop(
        "INSERT IGNORE INTO ai_explicit (id, a)
         VALUES (1800000, 'ignored')",
    )
    .await
    .unwrap();
    assert_eq!(c.last_insert_id(), None);
}

#[tokio::test]
async fn mysql_index_and_foreign_key_drop_forms() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE parents (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE children (
            id INT PRIMARY KEY,
            parent_id INT,
            name VARCHAR(20),
            INDEX idx_name (name),
            CONSTRAINT fk_parent FOREIGN KEY (parent_id) REFERENCES parents(id)
        )",
    )
    .await
    .unwrap();

    c.query_drop("ALTER TABLE children DROP INDEX IDX_NAME")
        .await
        .unwrap();
    let indexes: Vec<String> = c
        .query("SHOW INDEX FROM children")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(!indexes.iter().any(|name| name == "idx_name"));

    c.query_drop("CREATE UNIQUE INDEX uniq_name ON children (name)")
        .await
        .unwrap();
    c.query_drop("DROP INDEX uniq_name ON children")
        .await
        .unwrap();
    let indexes: Vec<String> = c
        .query("SHOW INDEX FROM children")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(!indexes.iter().any(|name| name == "uniq_name"));

    c.query_drop("ALTER TABLE children DROP FOREIGN KEY fk_parent")
        .await
        .unwrap();
    c.query_drop("INSERT INTO children VALUES (1, 999, 'orphan')")
        .await
        .unwrap();
}

#[tokio::test]
async fn multi_object_drop_processes_every_name() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    for name in ["drop_first", "drop_second", "drop_third"] {
        c.query_drop(format!("CREATE TABLE {name} (id INT PRIMARY KEY)"))
            .await
            .unwrap();
    }
    c.query_drop("DROP TABLE drop_first, drop_second, drop_third")
        .await
        .unwrap();
    let remaining: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.tables \
             WHERE table_name IN ('drop_first', 'drop_second', 'drop_third')",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remaining, 0);

    c.query_drop("CREATE TABLE preserved_first (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE preserved_second (id INT PRIMARY KEY)")
        .await
        .unwrap();
    assert!(c
        .query_drop("DROP TABLE preserved_first, missing_table, preserved_second")
        .await
        .is_err());
    c.query_drop("INSERT INTO preserved_first VALUES (1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO preserved_second VALUES (1)")
        .await
        .unwrap();
    c.query_drop("DROP TABLE IF EXISTS preserved_first, missing_table, preserved_second")
        .await
        .unwrap();

    c.query_drop("CREATE TABLE view_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE VIEW first_view AS SELECT id FROM view_source")
        .await
        .unwrap();
    c.query_drop("CREATE VIEW second_view AS SELECT id FROM view_source")
        .await
        .unwrap();
    c.query_drop("DROP VIEW first_view, second_view")
        .await
        .unwrap();
    assert!(c.query_drop("SELECT * FROM first_view").await.is_err());
    assert!(c.query_drop("SELECT * FROM second_view").await.is_err());
}

#[tokio::test]
async fn stored_set_operations_and_deep_view_chains_are_stack_safe() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE set_view_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO set_view_source VALUES (1), (2)")
        .await
        .unwrap();
    c.query_drop("CREATE VIEW set_view_inner AS SELECT id FROM set_view_source")
        .await
        .unwrap();
    c.query_drop(
        "CREATE VIEW set_view_outer AS
         SELECT id FROM set_view_inner UNION ALL SELECT id FROM set_view_source",
    )
    .await
    .unwrap();

    let count: i64 = c
        .query_first("SELECT COUNT(*) FROM set_view_outer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 4);

    let mut previous = "set_view_outer".to_string();
    for depth in 0..24 {
        let view = format!("nested_set_view_{depth}");
        c.query_drop(format!("CREATE VIEW {view} AS SELECT id FROM {previous}"))
            .await
            .unwrap();
        previous = view;
    }
    let nested_count: i64 = c
        .query_first(format!("SELECT COUNT(*) FROM {previous}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(nested_count, 4);

    // Static view validation rejects a forward reference before it can form a
    // cycle. The execution-depth guard remains covered on the base recursion
    // branch for catalogs created by older versions.
    let error = c
        .query_drop("CREATE VIEW cyclic_set_view_a AS SELECT id FROM cyclic_set_view_b")
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("no such table: cyclic_set_view_b"),
        "unexpected error: {error}"
    );

    let source_count: i64 = c
        .query_first("SELECT COUNT(*) FROM set_view_source")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(source_count, 2);
}

#[tokio::test]
async fn dropping_a_column_preserves_foreign_key_positions() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE parents (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE children (
            id INT PRIMARY KEY,
            obsolete INT,
            parent_id INT,
            payload INT,
            CONSTRAINT fk_parent FOREIGN KEY (parent_id) REFERENCES parents(id)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO parents VALUES (7)")
        .await
        .unwrap();

    c.query_drop("ALTER TABLE children DROP COLUMN obsolete")
        .await
        .unwrap();
    c.query_drop("INSERT INTO children VALUES (1, 7, 999)")
        .await
        .unwrap();
    assert!(c
        .query_drop("INSERT INTO children VALUES (2, 999, 7)")
        .await
        .is_err());

    let column: String = c
        .query_first(
            "SELECT column_name FROM information_schema.key_column_usage \
             WHERE table_name = 'children' AND constraint_name = 'fk_parent'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(column, "parent_id");
}

#[tokio::test]
async fn dropping_an_indexed_column_removes_dependent_indexes() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE indexed_columns (
            id INT PRIMARY KEY,
            obsolete VARCHAR(20),
            retained INT,
            INDEX idx_obsolete (obsolete),
            UNIQUE INDEX uniq_obsolete_retained (obsolete, retained),
            INDEX idx_retained (retained)
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO indexed_columns VALUES
            (1, 'first', 10),
            (2, 'second', 20)",
    )
    .await
    .unwrap();

    c.query_drop("ALTER TABLE indexed_columns DROP COLUMN obsolete")
        .await
        .unwrap();

    let indexes: Vec<String> = c
        .query("SHOW INDEX FROM indexed_columns")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(!indexes.iter().any(|name| name == "idx_obsolete"));
    // An index of several columns loses only this one, as in MySQL.
    assert!(indexes.iter().any(|name| name == "uniq_obsolete_retained"));
    assert!(indexes.iter().any(|name| name == "idx_retained"));

    let rows: Vec<(i64, i64)> = c
        .query("SELECT id, retained FROM indexed_columns ORDER BY retained")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 10), (2, 20)]);
}

#[tokio::test]
async fn adding_not_null_columns_backfills_mysql_implicit_values() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE alter_defaults (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO alter_defaults VALUES (1)")
        .await
        .unwrap();

    c.query_drop("ALTER TABLE alter_defaults ADD label VARCHAR(20) NOT NULL")
        .await
        .unwrap();
    c.query_drop("ALTER TABLE alter_defaults ADD attempts INT NOT NULL")
        .await
        .unwrap();

    let row: (String, i64) = c
        .query_first("SELECT label, attempts FROM alter_defaults WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row, (String::new(), 0));

    assert!(c
        .query_drop("INSERT INTO alter_defaults (id) VALUES (2)")
        .await
        .is_err());
}

#[tokio::test]
async fn update_order_by_limit_changes_only_the_ordered_rows() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE users (
            id INT PRIMARY KEY,
            first_name VARCHAR(20),
            active INT
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO users VALUES
            (1, 'Zoe', 0),
            (2, 'Ada', 0),
            (3, 'Ada', 0),
            (4, 'Mia', 0)",
    )
    .await
    .unwrap();

    c.query_drop(
        "UPDATE users SET active = 1
         ORDER BY first_name ASC, users.id ASC LIMIT 1",
    )
    .await
    .unwrap();
    assert_eq!(c.affected_rows(), 1);

    let active: Vec<i64> = c
        .query("SELECT id FROM users WHERE active = 1 ORDER BY id")
        .await
        .unwrap();
    assert_eq!(active, vec![2]);

    c.query_drop(
        "UPDATE users SET active = 2
         ORDER BY first_name DESC, id DESC LIMIT 2",
    )
    .await
    .unwrap();
    let updated: Vec<i64> = c
        .query("SELECT id FROM users WHERE active = 2 ORDER BY id")
        .await
        .unwrap();
    assert_eq!(updated, vec![1, 4]);

    c.query_drop(
        "UPDATE users SET first_name = 'ORDER BY is data', active = 3
         WHERE active = 0
         ORDER BY first_name ASC, id ASC LIMIT 1",
    )
    .await
    .unwrap();
    let filtered: Vec<i64> = c
        .query("SELECT id FROM users WHERE active = 3")
        .await
        .unwrap();
    assert_eq!(filtered, vec![3]);
}

#[tokio::test]
async fn update_and_delete_limit_bound_the_matching_rows() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE limited_mutations (
            id INT PRIMARY KEY,
            bucket INT,
            active INT
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO limited_mutations VALUES
            (1, 7, 0),
            (2, 7, 0),
            (3, 7, 0)",
    )
    .await
    .unwrap();

    c.query_drop("UPDATE limited_mutations SET active = 1 WHERE bucket = 7 LIMIT 0")
        .await
        .unwrap();
    assert_eq!(c.affected_rows(), 0);
    c.query_drop("DELETE FROM limited_mutations WHERE bucket = 7 LIMIT 0")
        .await
        .unwrap();
    assert_eq!(c.affected_rows(), 0);

    c.query_drop("UPDATE limited_mutations SET active = 1 WHERE bucket = 7 LIMIT 1")
        .await
        .unwrap();
    assert_eq!(c.affected_rows(), 1);
    let updated: i64 = c
        .query_first("SELECT COUNT(*) FROM limited_mutations WHERE active = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated, 1);

    c.query_drop("DELETE FROM limited_mutations WHERE bucket = 7 LIMIT 1")
        .await
        .unwrap();
    assert_eq!(c.affected_rows(), 1);
    let remaining: i64 = c
        .query_first("SELECT COUNT(*) FROM limited_mutations")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remaining, 2);
}

#[tokio::test]
async fn create_database_fails_instead_of_succeeding_as_a_noop() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let error = c
        .query_drop("CREATE DATABASE unsupported_database")
        .await
        .unwrap_err();
    match error {
        mysql_async::Error::Server(error) => {
            assert_eq!(error.code, 1235);
            assert!(error.message.contains("single `elyra` database"));
        }
        other => panic!("expected a server error, got {other:?}"),
    }

    let databases: Vec<String> = c.query("SHOW DATABASES").await.unwrap();
    assert_eq!(databases, vec!["information_schema", "elyra"]);

    let error = c.query_drop("DROP DATABASE elyra").await.unwrap_err();
    assert!(
        matches!(error, mysql_async::Error::Server(error) if error.code == 1235),
        "DROP DATABASE must fail loudly too"
    );
}

/// A read-only user must be able to *connect*. Clients send session setup
/// before handing control back to the caller -- PyMySQL issues `SET NAMES` from
/// `connect()` itself -- so a session statement classified as ADMIN does not
/// merely fail, it makes the account unusable.
#[tokio::test]
async fn session_setup_statements_need_no_privilege() {
    let srv = TestServer::start_with_tiers(&[
        ("admin", "adminpw", elyra_core::Privilege::Admin),
        ("reader", "readerpw", elyra_core::Privilege::Read),
    ])
    .await;

    let mut c = srv.conn_as("reader", "readerpw").await;
    for sql in [
        "SET NAMES utf8mb4",
        "SET NAMES utf8mb4 COLLATE utf8mb4_general_ci",
        "SET autocommit=1",
        "SET SESSION group_concat_max_len=1024",
        "SET @user_var = 1",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("a read-only session must accept `{sql}`: {e:?}"));
    }

    // ... while a statement that really does need ADMIN is still refused.
    let denied = c
        .query_drop("CREATE TABLE nope (id INT)")
        .await
        .unwrap_err();
    // MySQL's 1142, its text; the host is the client's, as USER() gives it.
    assert!(
        matches!(denied, mysql_async::Error::Server(ref e) if e.code == 1142
            && e.message == "CREATE command denied to user 'reader'@'localhost' for table 'nope'"),
        "{denied:?}"
    );
}

/// An account configured at startup with the `write` tier can write. It has no
/// stored record, and the per-privilege check found no grants for it and fell
/// back to read, refusing every INSERT, UPDATE and DELETE. A `read` account is
/// still refused, and a stored account is still held to its grants.
#[tokio::test]
async fn a_configured_write_account_can_write() {
    let srv = TestServer::start_with_tiers(&[
        ("admin", "adminpw", elyra_core::Privilege::Admin),
        ("writer", "writerpw", elyra_core::Privilege::Write),
        ("reader", "readerpw", elyra_core::Privilege::Read),
    ])
    .await;
    let mut admin = srv.conn_as("admin", "adminpw").await;
    for sql in [
        "CREATE TABLE tiered (id INT PRIMARY KEY, v INT)",
        "CREATE USER stored_reader IDENTIFIED BY 'passw0rd'",
    ] {
        admin.query_drop(sql).await.unwrap();
    }

    let mut writer = srv.conn_as("writer", "writerpw").await;
    for sql in [
        "INSERT INTO tiered VALUES (1, 1)",
        "UPDATE tiered SET v = 2 WHERE id = 1",
        "INSERT INTO tiered VALUES (2, 2)",
        "DELETE FROM tiered WHERE id = 2",
    ] {
        writer
            .query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("writer: {sql}: {e:?}"));
    }
    let v: Option<i64> = writer
        .query_first("SELECT v FROM tiered WHERE id = 1")
        .await
        .unwrap();
    assert_eq!(v, Some(2));

    let mut reader = srv.conn_as("reader", "readerpw").await;
    assert!(reader
        .query_drop("INSERT INTO tiered VALUES (3, 3)")
        .await
        .is_err());
    let mut stored = srv.conn_as("stored_reader", "passw0rd").await;
    assert!(stored
        .query_drop("INSERT INTO tiered VALUES (4, 4)")
        .await
        .is_err());
}

/// Declared integer width is a constraint, not just documentation: storage is
/// 64-bit for every integer type, so nothing else stops a `TINYINT` holding 300
/// (ESQL-56). Widths live in a separate catalog key, so a table created before
/// this existed keeps the old behaviour instead of changing under the user.
#[tokio::test]
async fn integer_width_is_enforced_and_survives_alter() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    for (i, (ty, ok, too_big)) in [
        ("TINYINT", 127i64, 128i64),
        ("SMALLINT", 32767, 32768),
        ("MEDIUMINT", 8388607, 8388608),
        ("INT", 2147483647, 2147483648),
    ]
    .iter()
    .enumerate()
    {
        let t = format!("w{i}");
        c.query_drop(format!("CREATE TABLE {t} (a {ty})"))
            .await
            .unwrap();
        c.query_drop(format!("INSERT INTO {t} VALUES ({ok})"))
            .await
            .unwrap();
        match c
            .query_drop(format!("INSERT INTO {t} VALUES ({too_big})"))
            .await
            .unwrap_err()
        {
            mysql_async::Error::Server(e) => {
                assert_eq!(e.code, 1264, "{ty}");
                assert_eq!(e.state, "22003", "{ty}");
            }
            other => panic!("{ty} accepted {too_big}: {other:?}"),
        }
    }

    // Unsigned bounds, and the negative end of a signed one.
    c.query_drop("CREATE TABLE wu (a TINYINT UNSIGNED, b TINYINT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO wu VALUES (255, -128)")
        .await
        .unwrap();
    for bad in [
        "INSERT INTO wu VALUES (256, 0)",
        "INSERT INTO wu VALUES (0, -129)",
    ] {
        assert!(
            matches!(c.query_drop(bad).await.unwrap_err(),
                     mysql_async::Error::Server(ref e) if e.code == 1264),
            "{bad}"
        );
    }

    // BIGINT has no narrower bound to apply.
    c.query_drop("CREATE TABLE wb (a BIGINT)").await.unwrap();
    c.query_drop("INSERT INTO wb VALUES (9223372036854775807)")
        .await
        .unwrap();

    // The width list has to track ALTER, or it drifts out of alignment with the
    // columns and starts rejecting the wrong ones.
    c.query_drop("CREATE TABLE wa (id INT PRIMARY KEY, a BIGINT)")
        .await
        .unwrap();
    c.query_drop("ALTER TABLE wa ADD COLUMN t TINYINT")
        .await
        .unwrap();
    assert!(matches!(
        c.query_drop("INSERT INTO wa VALUES (1,1,300)").await.unwrap_err(),
        mysql_async::Error::Server(ref e) if e.code == 1264
    ));
    c.query_drop("INSERT INTO wa VALUES (2,1,100)")
        .await
        .unwrap();
    c.query_drop("ALTER TABLE wa MODIFY t BIGINT")
        .await
        .unwrap();
    c.query_drop("INSERT INTO wa VALUES (3,1,300)")
        .await
        .unwrap();
    c.query_drop("ALTER TABLE wa DROP COLUMN a").await.unwrap();
    c.query_drop("INSERT INTO wa VALUES (4, 999999999999)")
        .await
        .unwrap();

    // A table re-created under a name that had widths must not inherit them.
    c.query_drop("DROP TABLE wa").await.unwrap();
    c.query_drop("CREATE TABLE wa (a BIGINT)").await.unwrap();
    c.query_drop("INSERT INTO wa VALUES (9223372036854775807)")
        .await
        .unwrap();
}

#[tokio::test]
async fn alter_table_add_primary_key_reclusters_existing_rows_atomically() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE add_pk (tenant INT, id INT, label TEXT, INDEX label_idx(label))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO add_pk VALUES (2, 1, 'second'), (1, 2, 'third'), (1, 1, 'first')")
        .await
        .unwrap();
    c.query_drop("ALTER TABLE add_pk ADD PRIMARY KEY (tenant, id)")
        .await
        .unwrap();

    let rows: Vec<(i64, i64, String)> = c
        .query("SELECT tenant, id, label FROM add_pk")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, 1, "first".into()),
            (1, 2, "third".into()),
            (2, 1, "second".into()),
        ]
    );
    let indexed: Option<(i64, i64)> = c
        .query_first("SELECT tenant, id FROM add_pk WHERE label = 'second'")
        .await
        .unwrap();
    assert_eq!(indexed, Some((2, 1)));
    assert!(c
        .query_drop("INSERT INTO add_pk VALUES (1, 1, 'duplicate')")
        .await
        .is_err());

    for (table, values) in [
        ("add_pk_duplicate", "(1, 'a'), (1, 'b')"),
        ("add_pk_null", "(1, 'a'), (NULL, 'b')"),
    ] {
        c.query_drop(format!("CREATE TABLE {table} (id INT, label TEXT)"))
            .await
            .unwrap();
        c.query_drop(format!("INSERT INTO {table} VALUES {values}"))
            .await
            .unwrap();
        assert!(c
            .query_drop(format!("ALTER TABLE {table} ADD PRIMARY KEY (id)"))
            .await
            .is_err());
        let count: Option<i64> = c
            .query_first(format!("SELECT COUNT(*) FROM {table}"))
            .await
            .unwrap();
        assert_eq!(count, Some(2), "failed ALTER must preserve {table}");
        c.query_drop(format!("INSERT INTO {table} VALUES (2, 'still rowid')"))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn shadow_primary_key_generation_supports_subsequent_table_operations() {
    let srv = TestServer::start().await;
    let mut connection = srv.conn().await;

    connection
        .query_drop("CREATE TABLE gen_ops (id INT, label TEXT, INDEX label_idx(label))")
        .await
        .unwrap();
    connection
        .query_drop("INSERT INTO gen_ops VALUES (1, 'one'), (2, 'two'), (3, 'three')")
        .await
        .unwrap();
    connection
        .query_drop("ALTER TABLE gen_ops ADD PRIMARY KEY (id)")
        .await
        .unwrap();
    connection
        .query_drop("UPDATE gen_ops SET label = 'second' WHERE id = 2")
        .await
        .unwrap();
    let indexed: Option<i64> = connection
        .query_first("SELECT id FROM gen_ops WHERE label = 'second'")
        .await
        .unwrap();
    assert_eq!(indexed, Some(2));

    connection
        .query_drop("DELETE FROM gen_ops WHERE id = 1")
        .await
        .unwrap();
    connection
        .query_drop("INSERT INTO gen_ops VALUES (4, 'four')")
        .await
        .unwrap();
    connection
        .query_drop("RENAME TABLE gen_ops TO gen_ops_new")
        .await
        .unwrap();
    let rows: Vec<(i64, String)> = connection
        .query("SELECT id, label FROM gen_ops_new ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (2, "second".into()),
            (3, "three".into()),
            (4, "four".into()),
        ]
    );

    connection
        .query_drop("ANALYZE TABLE gen_ops_new")
        .await
        .unwrap();
    connection
        .query_drop("TRUNCATE TABLE gen_ops_new")
        .await
        .unwrap();
    let count: Option<i64> = connection
        .query_first("SELECT COUNT(*) FROM gen_ops_new")
        .await
        .unwrap();
    assert_eq!(count, Some(0));
    connection
        .query_drop("INSERT INTO gen_ops_new VALUES (5, 'after truncate')")
        .await
        .unwrap();
}

#[tokio::test]
async fn recreated_table_does_not_reuse_a_generation_being_cleaned() {
    let srv = TestServer::start().await;
    let mut connection = srv.conn().await;

    connection
        .query_drop("CREATE TABLE generation_reuse (id INT, payload TEXT)")
        .await
        .unwrap();
    for start in (0..20_000).step_by(1_000) {
        let values = (start..start + 1_000)
            .map(|id| format!("({id},'old-{id}')"))
            .collect::<Vec<_>>()
            .join(",");
        connection
            .query_drop(format!("INSERT INTO generation_reuse VALUES {values}"))
            .await
            .unwrap();
    }
    connection
        .query_drop("ALTER TABLE generation_reuse ADD PRIMARY KEY (id)")
        .await
        .unwrap();

    // The ALTER returns while its old physical generation is reclaimed. DROP
    // and CREATE must retain a generation watermark so this new table cannot
    // be placed back into the keyspace that cleanup is still deleting.
    connection
        .query_drop("DROP TABLE generation_reuse")
        .await
        .unwrap();
    connection
        .query_drop("CREATE TABLE generation_reuse (id INT PRIMARY KEY, payload TEXT)")
        .await
        .unwrap();
    connection
        .query_drop("INSERT INTO generation_reuse VALUES (1,'new')")
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let rows: Vec<(i64, String)> = connection
        .query("SELECT id, payload FROM generation_reuse")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, "new".into())]);

    // RENAME must also honor a watermark left by an earlier table that used
    // the destination name.
    connection
        .query_drop("DROP TABLE generation_reuse")
        .await
        .unwrap();
    connection
        .query_drop("CREATE TABLE generation_source (id INT PRIMARY KEY, payload TEXT)")
        .await
        .unwrap();
    connection
        .query_drop("INSERT INTO generation_source VALUES (2,'renamed')")
        .await
        .unwrap();
    connection
        .query_drop("RENAME TABLE generation_source TO generation_reuse")
        .await
        .unwrap();
    let renamed: Vec<(i64, String)> = connection
        .query("SELECT id, payload FROM generation_reuse")
        .await
        .unwrap();
    assert_eq!(renamed, vec![(2, "renamed".into())]);
}

/// ALTER TABLE inside a transaction commits it and takes effect at once, as in
/// MySQL: another connection is held to the new primary key before the first
/// one's COMMIT. (DDL used to run inside the transaction, where a write landing
/// between the ALTER and the COMMIT had to be caught by commit validation; that
/// window no longer exists.)
#[tokio::test]
async fn alter_add_primary_key_in_a_transaction_takes_effect_at_once() {
    let srv = TestServer::start().await;
    let mut ddl = srv.conn().await;
    let mut writer = srv.conn().await;

    ddl.query_drop("CREATE TABLE add_pk_race (id INT, label TEXT)")
        .await
        .unwrap();
    ddl.query_drop("START TRANSACTION").await.unwrap();
    ddl.query_drop("INSERT INTO add_pk_race VALUES (1, 'before')")
        .await
        .unwrap();
    ddl.query_drop("ALTER TABLE add_pk_race ADD PRIMARY KEY (id)")
        .await
        .unwrap();

    // Committed by the ALTER: visible to the other connection, and the key holds.
    let rows: Vec<(i64, String)> = writer
        .query("SELECT id, label FROM add_pk_race ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, "before".into())]);
    assert!(writer
        .query_drop("INSERT INTO add_pk_race VALUES (1, 'duplicate')")
        .await
        .is_err());
    writer
        .query_drop("INSERT INTO add_pk_race VALUES (2, 'after')")
        .await
        .unwrap();
    // The transaction the ALTER ended has nothing left to commit or undo.
    ddl.query_drop("ROLLBACK").await.unwrap();
    let rows: Vec<(i64, String)> = writer
        .query("SELECT id, label FROM add_pk_race ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, "before".into()), (2, "after".into())]);
}

/// The compact execution schema may store several MySQL declarations in the
/// same physical type, but schema tooling must still see the declaration the
/// user wrote and its standard width/precision metadata.
#[tokio::test]
async fn declared_types_survive_catalog_metadata_and_strict_character_limits() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE declared_type_test (
            i INT,
            bi BIGINT,
            v VARCHAR(4),
            c CHAR(2),
            tb TINYINT(1),
            b BOOLEAN,
            ts TIMESTAMP,
            dt DATETIME,
            tt TINYTEXT,
            t TEXT,
            mt MEDIUMTEXT,
            lt LONGTEXT,
            amount DECIMAL(16,2)
        )",
    )
    .await
    .unwrap();

    let metadata: Vec<ColumnMetadata> = c
        .query(
            "SELECT column_name, data_type, column_type,
                    character_maximum_length, numeric_precision, numeric_scale
             FROM information_schema.columns
             WHERE table_name = 'declared_type_test'
             ORDER BY ordinal_position",
        )
        .await
        .unwrap();
    assert_eq!(
        metadata,
        vec![
            (
                "i".into(),
                "int".into(),
                "int".into(),
                None,
                Some(10),
                Some(0)
            ),
            (
                "bi".into(),
                "bigint".into(),
                "bigint".into(),
                None,
                Some(19),
                Some(0)
            ),
            (
                "v".into(),
                "varchar".into(),
                "varchar(4)".into(),
                Some(4),
                None,
                None
            ),
            (
                "c".into(),
                "char".into(),
                "char(2)".into(),
                Some(2),
                None,
                None
            ),
            (
                "tb".into(),
                "tinyint".into(),
                "tinyint(1)".into(),
                None,
                Some(3),
                Some(0)
            ),
            (
                "b".into(),
                "tinyint".into(),
                "tinyint(1)".into(),
                None,
                Some(3),
                Some(0)
            ),
            (
                "ts".into(),
                "timestamp".into(),
                "timestamp".into(),
                None,
                None,
                None
            ),
            (
                "dt".into(),
                "datetime".into(),
                "datetime".into(),
                None,
                None,
                None
            ),
            (
                "tt".into(),
                "tinytext".into(),
                "tinytext".into(),
                Some(255),
                None,
                None
            ),
            (
                "t".into(),
                "text".into(),
                "text".into(),
                Some(65_535),
                None,
                None
            ),
            (
                "mt".into(),
                "mediumtext".into(),
                "mediumtext".into(),
                Some(16_777_215),
                None,
                None
            ),
            (
                "lt".into(),
                "longtext".into(),
                "longtext".into(),
                Some(4_294_967_295),
                None,
                None
            ),
            (
                "amount".into(),
                "decimal".into(),
                "decimal(16,2)".into(),
                None,
                Some(16),
                Some(2)
            ),
        ]
    );

    let show: Vec<(String, String, String, String, Option<String>, String)> = c
        .query("SHOW COLUMNS FROM declared_type_test")
        .await
        .unwrap();
    assert_eq!(show[2].1, "varchar(4)");
    assert_eq!(show[4].1, "tinyint(1)");
    assert_eq!(show[6].1, "timestamp");
    let ddl: Option<(String, String)> = c
        .query_first("SHOW CREATE TABLE declared_type_test")
        .await
        .unwrap();
    let ddl = ddl.unwrap().1;
    assert!(ddl.contains("`v` varchar(4)"), "{ddl}");
    assert!(ddl.contains("`ts` timestamp"), "{ddl}");

    // The sidecars are part of a schema copy and follow an ALTER type change.
    c.query_drop("CREATE TABLE declared_type_copy LIKE declared_type_test")
        .await
        .unwrap();
    c.query_drop("ALTER TABLE declared_type_copy MODIFY v VARCHAR(5)")
        .await
        .unwrap();
    let copied: Option<(String, Option<i64>)> = c
        .query_first(
            "SELECT column_type, character_maximum_length
             FROM information_schema.columns
             WHERE table_name = 'declared_type_copy' AND column_name = 'v'",
        )
        .await
        .unwrap();
    assert_eq!(copied, Some(("varchar(5)".into(), Some(5))));

    c.query_drop("CREATE TABLE declared_type_ctas (v VARCHAR(3)) AS SELECT 'ok' AS v")
        .await
        .unwrap();
    let ctas: Option<(String, Option<i64>)> = c
        .query_first(
            "SELECT column_type, character_maximum_length
             FROM information_schema.columns
             WHERE table_name = 'declared_type_ctas' AND column_name = 'v'",
        )
        .await
        .unwrap();
    assert_eq!(ctas, Some(("varchar(3)".into(), Some(3))));

    c.query_drop("SET SESSION sql_mode='STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'")
        .await
        .unwrap();
    match c
        .query_drop(
            "CREATE TABLE declared_type_ctas_too_long (v VARCHAR(3)) AS SELECT 'toolong' AS v",
        )
        .await
        .unwrap_err()
    {
        mysql_async::Error::Server(error) => {
            assert_eq!(error.code, 1406);
            assert_eq!(error.state, "22001");
        }
        other => panic!("expected data-too-long from strict CTAS, got {other:?}"),
    }
    c.query_drop("CREATE TABLE declared_widths (id INT PRIMARY KEY, v VARCHAR(4), c CHAR(2))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO declared_widths VALUES (1, 'åäöü', 'xy')")
        .await
        .unwrap();
    match c
        .query_drop("ALTER TABLE declared_widths MODIFY v VARCHAR(3)")
        .await
        .unwrap_err()
    {
        // MySQL truncates a string kept in its type with 1265, not 1406.
        mysql_async::Error::Server(error) => {
            assert_eq!(error.code, 1265);
            assert_eq!(error.state, "01000");
        }
        other => panic!("expected data-truncated from strict ALTER, got {other:?}"),
    }
    c.query_drop("CREATE TABLE declared_numeric_width (v INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO declared_numeric_width VALUES (123)")
        .await
        .unwrap();
    match c
        .query_drop("ALTER TABLE declared_numeric_width MODIFY v VARCHAR(2)")
        .await
        .unwrap_err()
    {
        mysql_async::Error::Server(error) => {
            assert_eq!(error.code, 1406);
            assert_eq!(error.state, "22001");
        }
        other => panic!("expected data-too-long from coercing strict ALTER, got {other:?}"),
    }
    for sql in [
        "INSERT INTO declared_widths VALUES (2, 'abcde', 'xy')",
        "INSERT INTO declared_widths VALUES (3, 'abcd', 'xyz')",
        "UPDATE declared_widths SET v = 'abcde' WHERE id = 1",
    ] {
        match c.query_drop(sql).await.unwrap_err() {
            mysql_async::Error::Server(error) => {
                assert_eq!(error.code, 1406, "{sql}");
                assert_eq!(error.state, "22001", "{sql}");
            }
            other => panic!("expected data-too-long for {sql}, got {other:?}"),
        }
    }

    c.query_drop("CREATE TABLE declared_width_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO declared_width_source VALUES (1)")
        .await
        .unwrap();
    match c
        .query_drop(
            "UPDATE declared_widths AS target
             JOIN declared_width_source AS source ON source.id = target.id
             SET target.v = 'abcde'",
        )
        .await
        .unwrap_err()
    {
        mysql_async::Error::Server(error) => {
            assert_eq!(error.code, 1406);
            assert_eq!(error.state, "22001");
        }
        other => panic!("expected data-too-long from multi-table update, got {other:?}"),
    }
}

/// A table cannot hold two columns of the same name: name resolution would pick
/// one and the other would be unreachable but still occupy a slot in every row
/// (ESQL-57).
#[tokio::test]
async fn a_duplicate_column_name_is_refused() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let dup = c
        .query_drop("CREATE TABLE d (a INT, b INT, a TEXT)")
        .await
        .unwrap_err();
    match dup {
        mysql_async::Error::Server(ref e) => {
            assert_eq!(e.code, 1060);
            assert_eq!(e.state, "42S21");
        }
        other => panic!("expected 1060, got {other:?}"),
    }

    c.query_drop("CREATE TABLE d (id INT PRIMARY KEY, a INT)")
        .await
        .unwrap();
    // Case-insensitively, as MySQL compares column names.
    for sql in [
        "ALTER TABLE d ADD COLUMN a INT",
        "ALTER TABLE d ADD COLUMN A INT",
        "ALTER TABLE d ADD COLUMN b INT, ADD COLUMN a INT",
    ] {
        assert!(
            matches!(c.query_drop(sql).await.unwrap_err(),
                     mysql_async::Error::Server(ref e) if e.code == 1060),
            "{sql}"
        );
    }
    // The refused multi-operation ALTER left nothing behind (see #37).
    let cols: Vec<(String, String, String, String, Option<String>, String)> =
        c.query("SHOW COLUMNS FROM d").await.unwrap();
    assert_eq!(cols.len(), 2, "a failed ALTER must not add columns");
}

/// A self-referencing `ON DELETE CASCADE` has to follow the chain, or deleting
/// the root of a hierarchy leaves rows pointing at a parent that is gone
/// (ESQL-59).
#[tokio::test]
async fn a_self_referencing_cascade_follows_the_chain() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE cc (id INT PRIMARY KEY, p INT,
         FOREIGN KEY (p) REFERENCES cc(id) ON DELETE CASCADE)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO cc VALUES (1,NULL),(2,1),(3,2),(4,3)")
        .await
        .unwrap();

    c.query_drop("DELETE FROM cc WHERE id = 1").await.unwrap();
    let left: Option<i64> = c.query_first("SELECT COUNT(*) FROM cc").await.unwrap();
    assert_eq!(left, Some(0), "the whole chain must go, not just the root");

    // Without CASCADE, a row that is still referenced blocks the delete -- and a
    // referencing row is not exempt just because it is in the same table.
    c.query_drop("CREATE TABLE nc (id INT PRIMARY KEY, p INT, FOREIGN KEY (p) REFERENCES nc(id))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO nc VALUES (1,NULL),(2,1)")
        .await
        .unwrap();
    assert!(matches!(
        c.query_drop("DELETE FROM nc WHERE id = 1").await.unwrap_err(),
        mysql_async::Error::Server(ref e) if e.code == 1451 || e.code == 1452
    ));
    let left: Option<i64> = c.query_first("SELECT COUNT(*) FROM nc").await.unwrap();
    assert_eq!(left, Some(2));
}

/// MySQL checks a foreign key as each row of a multi-row `INSERT` is written, so
/// a row may reference one written earlier in the same statement -- or itself.
/// Every dump tool batches inserts, so without this a table with a
/// `parent_id`-shaped key cannot be restored (ESQL-58).
#[tokio::test]
async fn a_batched_insert_satisfies_its_own_self_referencing_key() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE emp (id INT PRIMARY KEY, boss INT, FOREIGN KEY (boss) REFERENCES emp(id))",
    )
    .await
    .unwrap();

    // A hierarchy in one statement, parents before children.
    c.query_drop("INSERT INTO emp VALUES (1,NULL),(2,1),(3,2)")
        .await
        .unwrap();
    let n: Option<i64> = c.query_first("SELECT COUNT(*) FROM emp").await.unwrap();
    assert_eq!(n, Some(3));

    // A row may reference itself.
    c.query_drop("INSERT INTO emp VALUES (5,5)").await.unwrap();

    // ... but only rows *earlier* in the statement count, as in MySQL.
    let forward = c
        .query_drop("INSERT INTO emp VALUES (7,8),(8,NULL)")
        .await
        .unwrap_err();
    assert!(
        matches!(forward, mysql_async::Error::Server(ref e) if e.code == 1452),
        "a forward reference must still fail: {forward:?}"
    );

    // A parent that exists nowhere is still refused, and nothing is written.
    let missing = c
        .query_drop("INSERT INTO emp VALUES (10,NULL),(11,99)")
        .await
        .unwrap_err();
    assert!(matches!(missing, mysql_async::Error::Server(ref e) if e.code == 1452));
    let n: Option<i64> = c.query_first("SELECT COUNT(*) FROM emp").await.unwrap();
    assert_eq!(n, Some(4), "the refused batch must not have been written");

    // A composite self key behaves the same way.
    c.query_drop(
        "CREATE TABLE comp (a INT, b INT, pa INT, pb INT, PRIMARY KEY (a,b),
         FOREIGN KEY (pa,pb) REFERENCES comp(a,b))",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO comp VALUES (1,1,NULL,NULL),(2,2,1,1)")
        .await
        .unwrap();
    let bad = c
        .query_drop("INSERT INTO comp VALUES (3,3,9,9)")
        .await
        .unwrap_err();
    assert!(matches!(bad, mysql_async::Error::Server(ref e) if e.code == 1452));

    // A key pointing at another table is unaffected by any of this.
    c.query_drop("CREATE TABLE par (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE ch (id INT PRIMARY KEY, pid INT, FOREIGN KEY (pid) REFERENCES par(id))",
    )
    .await
    .unwrap();
    let orphan = c
        .query_drop("INSERT INTO ch VALUES (1,99)")
        .await
        .unwrap_err();
    assert!(matches!(orphan, mysql_async::Error::Server(ref e) if e.code == 1452));
    c.query_drop("INSERT INTO par VALUES (99)").await.unwrap();
    c.query_drop("INSERT INTO ch VALUES (1,99)").await.unwrap();
}

/// `UNSIGNED` is a constraint, not a width. Every integer width is stored as 64
/// bits here, but the signedness has to be enforced on all of them or the same
/// schema is enforced inconsistently -- which is what happened while only
/// `BIGINT UNSIGNED` mapped to the unsigned type.
#[tokio::test]
async fn unsigned_is_enforced_on_every_integer_width() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    for (i, ty) in [
        "TINYINT UNSIGNED",
        "SMALLINT UNSIGNED",
        "MEDIUMINT UNSIGNED",
        "INT UNSIGNED",
        "INTEGER UNSIGNED",
        "BIGINT UNSIGNED",
    ]
    .iter()
    .enumerate()
    {
        let table = format!("uns_{i}");
        c.query_drop(format!("CREATE TABLE {table} (a {ty})"))
            .await
            .unwrap();

        // MySQL answers 1264 / 22003 for a value the column cannot hold.
        match c
            .query_drop(format!("INSERT INTO {table} VALUES (-1)"))
            .await
            .unwrap_err()
        {
            mysql_async::Error::Server(e) => {
                assert_eq!(e.code, 1264, "{ty}");
                assert_eq!(e.state, "22003", "{ty}");
            }
            other => panic!("{ty} accepted -1 or failed oddly: {other:?}"),
        }

        // Non-negative values still store and read back unchanged.
        c.query_drop(format!("INSERT INTO {table} VALUES (7)"))
            .await
            .unwrap();
        let v: Option<u64> = c
            .query_first(format!("SELECT a FROM {table}"))
            .await
            .unwrap();
        assert_eq!(v, Some(7), "{ty}");

        // ... and the column advertises itself as unsigned.
        let ddl: Option<(String, String)> = c
            .query_first(format!("SHOW CREATE TABLE {table}"))
            .await
            .unwrap();
        assert!(ddl.unwrap().1.contains(" unsigned "), "{ty}");
    }

    // A signed column is unaffected.
    c.query_drop("CREATE TABLE signed_col (a INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO signed_col VALUES (-1)")
        .await
        .unwrap();
    let v: Option<i64> = c.query_first("SELECT a FROM signed_col").await.unwrap();
    assert_eq!(v, Some(-1));

    // AUTO_INCREMENT over an unsigned key is the shape Laravel generates for
    // `$table->increments('id')`, so it has to keep working.
    c.query_drop(
        "CREATE TABLE uns_ai (id INT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, n INT UNSIGNED)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO uns_ai (n) VALUES (5),(7)")
        .await
        .unwrap();
    let ids: Vec<u64> = c.query("SELECT id FROM uns_ai ORDER BY id").await.unwrap();
    assert_eq!(ids, vec![1, 2]);
    let sum: Option<u64> = c.query_first("SELECT SUM(n) FROM uns_ai").await.unwrap();
    assert_eq!(sum, Some(12));
}

/// Result metadata must name the source table. Without it a client cannot tell
/// the two `id` columns of a join apart: not by name (they collide, exactly as
/// in MySQL) and not by metadata. Every expectation below was read off MySQL 8.4
/// on the same schema.
#[tokio::test]
async fn result_metadata_reports_the_source_table() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE meta_a (id INT PRIMARY KEY, name VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE meta_b (id INT PRIMARY KEY, a_id INT, label VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO meta_a VALUES (1,'Ada')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO meta_b VALUES (1,1,'post')")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE `meta.dot` (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO `meta.dot` VALUES (1)")
        .await
        .unwrap();

    // (sql, expected "table.column" per result column)
    for (sql, expected) in [
        (
            "SELECT * FROM meta_a JOIN meta_b ON meta_b.a_id = meta_a.id",
            vec![
                "meta_a.id",
                "meta_a.name",
                "meta_b.id",
                "meta_b.a_id",
                "meta_b.label",
            ],
        ),
        (
            "SELECT meta_a.name, meta_b.label FROM meta_a JOIN meta_b ON meta_b.a_id = meta_a.id",
            vec!["meta_a.name", "meta_b.label"],
        ),
        ("SELECT * FROM meta_a", vec!["meta_a.id", "meta_a.name"]),
        (
            "SELECT elyra.meta_a.id FROM elyra.meta_a",
            vec!["meta_a.id"],
        ),
        // The alias, not the table name -- as MySQL reports it.
        ("SELECT x.id FROM meta_a x", vec!["x.id"]),
        ("SELECT x.* FROM meta_a x", vec!["x.id", "x.name"]),
        ("SELECT elyra.x.id FROM elyra.meta_a x", vec!["x.id"]),
        (
            "SELECT `meta.dot`.id FROM elyra.`meta.dot`",
            vec!["meta.dot.id"],
        ),
        (
            "SELECT `alias.dot`.id FROM meta_a AS `alias.dot`",
            vec!["alias.dot.id"],
        ),
        // A computed column has no source table in MySQL either.
        (
            "SELECT id + 1 AS next, name FROM meta_a",
            vec![".next", "meta_a.name"],
        ),
        ("SELECT COUNT(*) AS c FROM meta_a", vec![".c"]),
    ] {
        let result = c.query_iter(sql).await.unwrap();
        let got: Vec<String> = result
            .columns()
            .expect("result set has columns")
            .iter()
            .map(|col| format!("{}.{}", col.table_str(), col.name_str()))
            .collect();
        result.drop_result().await.unwrap();
        assert_eq!(got, expected, "{sql}");
    }
}

/// `CREATE TABLE ... AS SELECT` over an aggregate used to fail with an
/// unresolvable column: the option-stripper treated the first `(` in the
/// statement as the start of a column list, so `COUNT(*)` truncated the query
/// there. Materialized views run through the same path, which is why an
/// aggregate view was impossible to create.
#[tokio::test]
async fn ctas_and_materialized_views_accept_aggregates() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE src (id INT PRIMARY KEY, g INT, v INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO src VALUES (1,1,10),(2,1,20),(3,2,30)")
        .await
        .unwrap();

    c.query_drop("CREATE TABLE agg AS SELECT g, COUNT(*) AS c, SUM(v) AS s FROM src GROUP BY g")
        .await
        .unwrap();
    let rows: Vec<(i64, i64, i64)> = c.query("SELECT g, c, s FROM agg ORDER BY g").await.unwrap();
    assert_eq!(rows, vec![(1, 2, 30), (2, 1, 30)]);

    // The same shape through a materialized view, plus a bare aggregate and a
    // derived table -- all of which contain a paren before any column list.
    c.query_drop("CREATE MATERIALIZED VIEW mv AS SELECT g, COUNT(*) AS c FROM src GROUP BY g")
        .await
        .unwrap();
    let mv: Vec<(i64, i64)> = c.query("SELECT g, c FROM mv ORDER BY g").await.unwrap();
    assert_eq!(mv, vec![(1, 2), (2, 1)]);

    c.query_drop("CREATE TABLE total AS SELECT COUNT(*) AS n FROM src")
        .await
        .unwrap();
    let total: Option<i64> = c.query_first("SELECT n FROM total").await.unwrap();
    assert_eq!(total, Some(3));

    c.query_drop(
        "CREATE TABLE derived AS SELECT * FROM (SELECT g, SUM(v) AS s FROM src GROUP BY g) x",
    )
    .await
    .unwrap();
    let derived: Option<i64> = c.query_first("SELECT COUNT(*) FROM derived").await.unwrap();
    assert_eq!(derived, Some(2));

    // Real table options are still stripped rather than reaching the parser.
    c.query_drop("CREATE TABLE opts (id INT) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4")
        .await
        .unwrap();
}

/// Constraints that are enforced must also be visible, or a dump taken through
/// `SHOW CREATE TABLE` silently loses them.
#[tokio::test]
async fn show_create_table_echoes_checks_and_foreign_keys() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE parent (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO parent VALUES (1)").await.unwrap();
    c.query_drop("CREATE TABLE child (id INT PRIMARY KEY, pid INT, qty INT, CHECK (qty > 0))")
        .await
        .unwrap();
    // Added by ALTER rather than declared, which is the form that was invisible.
    c.query_drop("ALTER TABLE child ADD FOREIGN KEY (pid) REFERENCES parent(id) ON DELETE CASCADE")
        .await
        .unwrap();

    let ddl: Option<(String, String)> = c.query_first("SHOW CREATE TABLE child").await.unwrap();
    let ddl = ddl.expect("SHOW CREATE TABLE returned no row").1;
    assert!(
        ddl.contains("CONSTRAINT `child_chk_1` CHECK ((`qty` > 0))"),
        "{ddl}"
    );
    assert!(
        ddl.contains("FOREIGN KEY (`pid`) REFERENCES `parent` (`id`)"),
        "{ddl}"
    );
    assert!(ddl.contains("ON DELETE CASCADE"), "{ddl}");

    // And the emitted DDL has to be accepted back, with the constraints live.
    let copy = ddl.replace("`child`", "`child_copy`");
    c.query_drop(copy).await.unwrap();
    let orphan = c
        .query_drop("INSERT INTO child_copy VALUES (1, 999, 1)")
        .await
        .unwrap_err();
    assert!(
        matches!(orphan, mysql_async::Error::Server(ref e) if e.code == 1452),
        "the round-tripped foreign key must still be enforced: {orphan:?}"
    );
}

/// Clients branch on the error code: an unknown column is not a missing table.
#[tokio::test]
async fn catalog_errors_use_the_specific_mysql_codes() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE codes (id INT PRIMARY KEY)")
        .await
        .unwrap();

    for (sql, code, state) in [
        ("SELECT nope FROM codes", 1054u16, "42S22"),
        ("SELECT * FROM missing_table", 1146, "42S02"),
    ] {
        match c.query_drop(sql).await.unwrap_err() {
            mysql_async::Error::Server(e) => {
                assert_eq!(e.code, code, "{sql}");
                assert_eq!(e.state, state, "{sql}");
            }
            other => panic!("expected a server error for {sql}, got {other:?}"),
        }
    }
}

/// A fractional literal compared against an integer key is a *comparison*, not a
/// value to store, so it must not be rounded into the key's domain: `k > 1024.5`
/// means `k >= 1025`, and `k = 1024.5` matches nothing. Every answer below was
/// verified against MySQL 8.4 on the same data.
#[tokio::test]
async fn fractional_bounds_on_an_integer_key_match_mysql() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE frac (k INT PRIMARY KEY, s INT)")
        .await
        .unwrap();
    let rows: Vec<String> = (-8..=2048).map(|i| format!("({i},{i})")).collect();
    for chunk in rows.chunks(500) {
        c.query_drop(format!("INSERT INTO frac VALUES {}", chunk.join(",")))
            .await
            .unwrap();
    }
    c.query_drop("CREATE INDEX ix_frac_s ON frac (s)")
        .await
        .unwrap();

    for (sql, expected) in [
        // The bound sits between two keys: strictness must not shift by one row.
        ("SELECT COUNT(*) FROM frac WHERE k > 1024.5", 1024),
        ("SELECT COUNT(*) FROM frac WHERE k >= 1024.5", 1024),
        ("SELECT COUNT(*) FROM frac WHERE k < 1024.5", 1033),
        ("SELECT COUNT(*) FROM frac WHERE k <= 1024.5", 1033),
        // Reversed operands, and a secondary index rather than the PK.
        ("SELECT COUNT(*) FROM frac WHERE 1024.5 < k", 1024),
        ("SELECT COUNT(*) FROM frac WHERE s > 1024.5", 1024),
        // Negative bounds round away from zero, so the direction matters there too.
        ("SELECT COUNT(*) FROM frac WHERE k > -3.5", 2052),
        ("SELECT COUNT(*) FROM frac WHERE k < -3.5", 5),
        // No integer equals a fractional literal -- via `=`, `IN` or `BETWEEN`.
        ("SELECT COUNT(*) FROM frac WHERE k = 1024.5", 0),
        ("SELECT COUNT(*) FROM frac WHERE s = 1024.5", 0),
        ("SELECT COUNT(*) FROM frac WHERE k IN (1024.5, 7)", 1),
        (
            "SELECT COUNT(*) FROM frac WHERE k BETWEEN 1024.5 AND 2048.5",
            1024,
        ),
        // Exact bounds keep their existing meaning.
        ("SELECT COUNT(*) FROM frac WHERE k > 1024", 1024),
        (
            "SELECT COUNT(*) FROM frac WHERE k BETWEEN 1025 AND 2048",
            1024,
        ),
    ] {
        let got: Option<i64> = c.query_first(sql).await.unwrap();
        assert_eq!(got, Some(expected), "{sql}");
    }
}

#[tokio::test]
async fn conditional_database_ddl_is_a_no_op() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // Laravel's MigrateCommand, container entrypoints and our own benches ask
    // for the database to *exist*, not to be new; that is satisfiable here.
    c.query_drop("CREATE DATABASE IF NOT EXISTS elyra")
        .await
        .unwrap();
    c.query_drop("CREATE SCHEMA IF NOT EXISTS laravel")
        .await
        .unwrap();
    c.query_drop("DROP DATABASE IF EXISTS never_created")
        .await
        .unwrap();

    let databases: Vec<String> = c.query("SHOW DATABASES").await.unwrap();
    assert_eq!(databases, vec!["information_schema", "elyra"]);

    // ... but dropping the database the session is using is not a no-op.
    let error = c
        .query_drop("DROP DATABASE IF EXISTS elyra")
        .await
        .unwrap_err();
    assert!(
        matches!(error, mysql_async::Error::Server(error) if error.code == 1235),
        "dropping the live database must fail even with IF EXISTS"
    );

    // The connection is still usable after each refusal.
    let one: Option<i32> = c.query_first("SELECT 1").await.unwrap();
    assert_eq!(one, Some(1));
}

#[tokio::test]
async fn alter_change_and_modify_accept_collation() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE collate_changes (
            id INT PRIMARY KEY,
            a TEXT,
            INDEX idx_a (a)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO collate_changes VALUES (1, 'Alpha')")
        .await
        .unwrap();

    c.query_drop(
        "ALTER TABLE collate_changes
         CHANGE a a2 TEXT COLLATE 'utf8mb4_bin'",
    )
    .await
    .unwrap();
    let binary_matches: i64 = c
        .query_first("SELECT COUNT(*) FROM collate_changes WHERE a2 = 'alpha'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binary_matches, 0);

    c.query_drop(
        "ALTER TABLE collate_changes
         MODIFY a2 TEXT COLLATE utf8mb4_0900_ai_ci",
    )
    .await
    .unwrap();
    let insensitive_matches: i64 = c
        .query_first("SELECT COUNT(*) FROM collate_changes WHERE a2 = 'alpha'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(insensitive_matches, 1);
}

#[tokio::test]
async fn standalone_rename_table_preserves_rows_indexes_and_auto_increment() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE rename_source (
            id INT NOT NULL AUTO_INCREMENT PRIMARY KEY,
            a INT,
            INDEX idx_a (a)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO rename_source (a) VALUES (10)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE rename_child (
            id INT PRIMARY KEY,
            source_id INT,
            CONSTRAINT fk_rename_source
                FOREIGN KEY (source_id) REFERENCES rename_source(id)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO rename_child VALUES (1, 1)")
        .await
        .unwrap();

    c.query_drop("RENAME TABLE rename_source TO rename_target")
        .await
        .unwrap();
    c.query_drop("UPDATE rename_child SET source_id = 1 WHERE id = 1")
        .await
        .unwrap();
    c.query_drop("INSERT INTO rename_target (a) VALUES (20)")
        .await
        .unwrap();
    let rows: Vec<(i64, i64)> = c
        .query("SELECT id, a FROM rename_target ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 10), (2, 20)]);

    let indexes: Vec<String> = c
        .query("SHOW INDEX FROM rename_target")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(indexes.iter().any(|name| name == "idx_a"));
    assert!(c.query_drop("SELECT * FROM rename_source").await.is_err());
}

#[tokio::test]
async fn alter_table_rename_index_rekeys_existing_entries() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE rename_index_table (
            id INT PRIMARY KEY,
            a INT,
            INDEX idx_old (a)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO rename_index_table VALUES (1, 10), (2, 20)")
        .await
        .unwrap();

    c.query_drop("ALTER TABLE rename_index_table RENAME INDEX idx_old TO idx_new")
        .await
        .unwrap();
    let indexes: Vec<String> = c
        .query("SHOW INDEX FROM rename_index_table")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(!indexes.iter().any(|name| name == "idx_old"));
    assert!(indexes.iter().any(|name| name == "idx_new"));

    let id: i64 = c
        .query_first("SELECT id FROM rename_index_table WHERE a = 20")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, 2);
}

#[tokio::test]
async fn multi_operation_alter_is_statement_atomic() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE alter_atomic_auto (
            id INT PRIMARY KEY,
            payload INT
        )",
    )
    .await
    .unwrap();
    assert!(c
        .query_drop(
            "ALTER TABLE alter_atomic_auto
             ADD COLUMN leaked INT DEFAULT 7,
             ADD INDEX leaked_idx (payload),
             DROP COLUMN no_such",
        )
        .await
        .is_err());
    let leaked_columns: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.columns
             WHERE table_name = 'alter_atomic_auto'
               AND column_name = 'leaked'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(leaked_columns, 0, "failed ALTER leaked an earlier column");
    let indexes: Vec<String> = c
        .query("SHOW INDEX FROM alter_atomic_auto")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(
        indexes.iter().all(|name| name != "leaked_idx"),
        "failed ALTER leaked an earlier index: {indexes:?}"
    );

    c.query_drop("CREATE TABLE alter_atomic_txn (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("START TRANSACTION").await.unwrap();
    c.query_drop("INSERT INTO alter_atomic_txn VALUES (1)")
        .await
        .unwrap();
    assert!(c
        .query_drop(
            "ALTER TABLE alter_atomic_txn
             ADD COLUMN leaked INT DEFAULT 7,
             DROP COLUMN no_such",
        )
        .await
        .is_err());
    c.query_drop("COMMIT").await.unwrap();

    let rows: Vec<i64> = c.query("SELECT id FROM alter_atomic_txn").await.unwrap();
    assert_eq!(
        rows,
        [1],
        "statement rollback discarded prior transaction work"
    );
    let leaked_columns: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.columns
             WHERE table_name = 'alter_atomic_txn'
               AND column_name = 'leaked'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        leaked_columns, 0,
        "failed ALTER leaked inside a transaction"
    );
}

#[tokio::test]
async fn add_auto_increment_primary_key_backfills_existing_rows() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE add_auto_primary (
            a INT NOT NULL,
            label VARCHAR(10),
            INDEX idx_a (a)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO add_auto_primary VALUES (30, 'c'), (10, 'a'), (20, 'b')")
        .await
        .unwrap();

    c.query_drop(
        "ALTER TABLE add_auto_primary
         ADD id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY",
    )
    .await
    .unwrap();
    let rows: Vec<(u64, i64, String)> = c
        .query("SELECT id, a, label FROM add_auto_primary ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, 30, "c".into()),
            (2, 10, "a".into()),
            (3, 20, "b".into())
        ]
    );

    c.query_drop("INSERT INTO add_auto_primary (a, label) VALUES (40, 'd')")
        .await
        .unwrap();
    assert_eq!(c.last_insert_id(), Some(4));
    let indexed_id: u64 = c
        .query_first("SELECT id FROM add_auto_primary WHERE a = 20")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(indexed_id, 3);
}

#[tokio::test]
async fn transactions_commit_and_rollback() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();

    // committed insert persists
    c.query_drop("BEGIN").await.unwrap();
    c.query_drop("INSERT INTO t VALUES (1, 10)").await.unwrap();
    c.query_drop("COMMIT").await.unwrap();

    // rolled-back insert does not
    c.query_drop("BEGIN").await.unwrap();
    c.query_drop("INSERT INTO t VALUES (2, 20)").await.unwrap();
    c.query_drop("ROLLBACK").await.unwrap();

    let ids: Vec<i64> = c.query("SELECT id FROM t ORDER BY id").await.unwrap();
    assert_eq!(ids, vec![1]);
}

#[tokio::test]
async fn transactional_update_keeps_unchanged_index_entries_visible() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE records (
            id INT PRIMARY KEY,
            lookup_key INT,
            note VARCHAR(20),
            INDEX lookup_key_idx (lookup_key)
        )",
    )
    .await
    .unwrap();

    c.query_drop("BEGIN").await.unwrap();
    c.query_drop("INSERT INTO records VALUES (1, 7, 'before')")
        .await
        .unwrap();
    c.query_drop("UPDATE records SET note = 'after' WHERE id = 1")
        .await
        .unwrap();

    let note: String = c
        .query_first("SELECT note FROM records WHERE lookup_key = 7")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(note, "after");

    c.query_drop("COMMIT").await.unwrap();
    let note: String = c
        .query_first("SELECT note FROM records WHERE lookup_key = 7")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(note, "after");
}

#[tokio::test]
async fn aggregation_and_group_by() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE sales (region VARCHAR(16), amount INT)")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO sales VALUES ('north',10),('north',30),('south',5),('south',15),('south',20)",
    )
    .await
    .unwrap();

    let mut rows: Vec<(String, i64, i64)> = c
        .query("SELECT region, COUNT(*), SUM(amount) FROM sales GROUP BY region")
        .await
        .unwrap();
    rows.sort();
    assert_eq!(rows, vec![("north".into(), 2, 40), ("south".into(), 3, 40)]);

    let total: i64 = c
        .query_first("SELECT SUM(amount) FROM sales")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(total, 80);
}

#[tokio::test]
async fn joins() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE authors (id INT PRIMARY KEY, name VARCHAR(32))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE books (id INT PRIMARY KEY, author_id INT, title VARCHAR(64))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO authors VALUES (1,'Tolkien'),(2,'Le Guin')")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO books VALUES (1,1,'The Hobbit'),(2,1,'LOTR'),(3,2,'A Wizard of Earthsea')",
    )
    .await
    .unwrap();

    let mut rows: Vec<(String, String)> = c
        .query(
            "SELECT a.name, b.title FROM authors a JOIN books b ON b.author_id = a.id ORDER BY b.id",
        )
        .await
        .unwrap();
    rows.sort();
    assert_eq!(
        rows,
        vec![
            ("Le Guin".into(), "A Wizard of Earthsea".into()),
            ("Tolkien".into(), "LOTR".into()),
            ("Tolkien".into(), "The Hobbit".into()),
        ]
    );
}

/// A WHERE predicate over the nullable side of a LEFT JOIN remains a residual
/// filter in the simple, ordered, and grouped execution paths.
#[tokio::test]
async fn left_join_antijoin_keeps_its_where_predicate() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE lj_posts (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE lj_meta (post_id INT NOT NULL, meta_key VARCHAR(255))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO lj_posts VALUES (1), (2)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO lj_meta VALUES (1, 'foo'), (2, 'bar')")
        .await
        .unwrap();

    for suffix in ["", " ORDER BY p.id", " GROUP BY p.id"] {
        let sql = format!(
            "SELECT p.id FROM lj_posts AS p \
             LEFT JOIN lj_meta AS m ON p.id = m.post_id AND m.meta_key = 'foo' \
             WHERE m.post_id IS NULL{suffix}"
        );
        let rows: Vec<i64> = c.query(sql).await.unwrap();
        assert_eq!(rows, [2], "{suffix:?}");
    }
}

/// A SELECT without FROM still evaluates its WHERE and applies LIMIT/OFFSET.
#[tokio::test]
async fn fromless_select_applies_where_limit_and_offset() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let rows: Vec<i64> = c.query("SELECT 1 AS x WHERE 1 = 0").await.unwrap();
    assert!(rows.is_empty());

    let rows: Vec<i64> = c.query("SELECT 1 AS x LIMIT 0").await.unwrap();
    assert!(rows.is_empty());

    let rows: Vec<i64> = c.query("SELECT 1 AS x LIMIT 1 OFFSET 1").await.unwrap();
    assert!(rows.is_empty());
}

/// MySQL uses an all-ones unsigned limit to express OFFSET without a bound.
#[tokio::test]
async fn mysql_unbounded_limit_sentinel_accepts_offset() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE lim (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO lim VALUES (1), (2), (3), (4), (5)")
        .await
        .unwrap();

    let rows: Vec<i64> = c
        .query("SELECT id FROM lim ORDER BY id LIMIT 18446744073709551615 OFFSET 2")
        .await
        .unwrap();
    assert_eq!(rows, [3, 4, 5]);
}

/// Native (binary) prepared statements via `exec*` -- exercises
/// COM_STMT_PREPARE + COM_STMT_EXECUTE with binary parameter binding and
/// binary result rows. This is the critical wire-protocol path.
#[tokio::test]
async fn native_prepared_statements() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // Constant expression through a prepared statement.
    let sum: i64 = c
        .exec_first("SELECT ? + ?", (40, 2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sum, 42);

    c.query_drop("CREATE TABLE items (id INT PRIMARY KEY, name VARCHAR(32), qty INT)")
        .await
        .unwrap();

    // Parameterised INSERT executed repeatedly (prepared once, executed thrice).
    let params = vec![(1, "apple", 5), (2, "pear", 8), (3, "plum", 13)];
    for (id, name, qty) in &params {
        c.exec_drop(
            "INSERT INTO items (id, name, qty) VALUES (?, ?, ?)",
            (id, name, qty),
        )
        .await
        .unwrap();
    }

    // Parameterised SELECT with a bound predicate.
    let name: String = c
        .exec_first("SELECT name FROM items WHERE id = ?", (2,))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(name, "pear");

    let rows: Vec<(i64, String, i64)> = c
        .exec(
            "SELECT id, name, qty FROM items WHERE qty >= ? ORDER BY id",
            (8,),
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(2, "pear".into(), 8), (3, "plum".into(), 13)]);
}

#[tokio::test]
async fn prepared_aggregate_rows_match_declared_result_types() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE measurements (id INT PRIMARY KEY, amount DOUBLE)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO measurements VALUES (1, 500.0), (2, 100.0)")
        .await
        .unwrap();

    let row: (f64, i64) = c
        .exec_first(
            "SELECT
                COALESCE(
                    MAX(CASE WHEN id = 1 THEN amount END) -
                    MIN(CASE WHEN id = 2 THEN amount END),
                    0
                ) AS difference,
                ABS(SUM(CASE WHEN id = ? THEN 1 ELSE 0 END)) AS matches
             FROM measurements",
            (1,),
        )
        .await
        .unwrap()
        .unwrap();
    // `matches` is DECIMAL, not BIGINT: SUM widens to DECIMAL as MySQL does, and
    // ABS keeps it exact rather than detouring through f64. It still reads as an
    // integer here because the value is whole.
    //
    // `difference` is a DOUBLE, as MySQL sends it: COALESCE of a DOUBLE and an
    // integer. It came back as text, COALESCE over aggregates having had no
    // type of its own.
    assert_eq!(row, (400.0, 1));
}

/// Qualified wildcard `alias.*` in the projection expands to that table's
/// columns. [ESQL-9]
#[tokio::test]
async fn qualified_wildcard() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE qa (id INT PRIMARY KEY, name VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE qb (id INT PRIMARY KEY, a_id INT, label VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO qa VALUES (1,'Ada'),(2,'Lin')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO qb VALUES (1,1,'post'),(2,2,'blog')")
        .await
        .unwrap();

    let result = c
        .query_iter("SELECT qa.* FROM qa JOIN qb ON qb.a_id = qa.id ORDER BY qa.id")
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "name"]);
    result.drop_result().await.unwrap();

    let result = c
        .query_iter("SELECT * FROM qa JOIN qb ON qb.a_id = qa.id ORDER BY qa.id")
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "name", "id", "a_id", "label"]);
    result.drop_result().await.unwrap();

    // a.* -> only qa's two columns
    let rows: Vec<(i64, String)> = c
        .query("SELECT qa.* FROM qa JOIN qb ON qb.a_id = qa.id ORDER BY qa.id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, "Ada".into()), (2, "Lin".into())]);

    // b.* -> qb's three columns
    let rows: Vec<(i64, i64, String)> = c
        .query("SELECT qb.* FROM qa JOIN qb ON qb.a_id = qa.id WHERE qa.id = 1")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 1, "post".into())]);
}

/// A selective predicate on the first relation should leave only a tiny driver,
/// then probe the joined table's secondary index.  Residual partner predicates
/// and NULL join keys must retain ordinary INNER JOIN semantics.
#[tokio::test]
async fn selective_join_drives_secondary_index_probes() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE sj_users (id BIGINT PRIMARY KEY, name VARCHAR(32))")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE sj_orders (id BIGINT PRIMARY KEY, user_id BIGINT NULL, active INT, \
         INDEX orders_user (user_id))",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO sj_users VALUES (1,'one'),(2,'two'),(3,'three')")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO sj_orders VALUES \
         (10,1,1),(11,1,0),(12,2,1),(13,NULL,1),(14,1,1)",
    )
    .await
    .unwrap();

    let rows: Vec<(String, i64)> = c
        .query(
            "SELECT u.name,o.id FROM sj_users u JOIN sj_orders o \
             ON u.id=o.user_id WHERE u.id=1 AND o.active=1 ORDER BY o.id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![("one".into(), 10), ("one".into(), 14)]);

    let plan: Vec<mysql_async::Row> = c
        .query(
            "EXPLAIN SELECT u.name,o.id FROM sj_users u JOIN sj_orders o \
             ON u.id=o.user_id WHERE u.id=1 AND o.active=1",
        )
        .await
        .unwrap();
    assert_eq!(plan.len(), 2);
    assert_eq!(
        plan[0].get::<String, _>("table").as_deref(),
        Some("sj_users")
    );
    assert_eq!(plan[0].get::<String, _>("key").as_deref(), Some("PRIMARY"));
    assert_eq!(
        plan[1].get::<String, _>("table").as_deref(),
        Some("sj_orders")
    );
    assert_eq!(
        plan[1].get::<String, _>("key").as_deref(),
        Some("orders_user")
    );
    assert!(plan[1]
        .get::<String, _>("Extra")
        .is_some_and(|extra| extra.contains("Indexed nested-loop join")));

    let rows: Vec<i64> = c
        .query(
            "SELECT o.id FROM sj_users u JOIN sj_orders o \
             ON u.id=o.user_id WHERE u.id=3 ORDER BY o.id",
        )
        .await
        .unwrap();
    assert!(rows.is_empty());

    c.query_drop("START TRANSACTION").await.unwrap();
    c.query_drop("INSERT INTO sj_orders VALUES (15,1,1)")
        .await
        .unwrap();
    let rows: Vec<i64> = c
        .query(
            "SELECT o.id FROM sj_users u JOIN sj_orders o ON u.id=o.user_id \
             WHERE u.id=1 AND o.active=1 ORDER BY o.id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![10, 14, 15]);
    c.query_drop("ROLLBACK").await.unwrap();
}

#[tokio::test]
async fn relation_qualifiers_follow_mysql_case_rules() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE qualifier_case_a (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE qualifier_case_b (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO qualifier_case_a VALUES (1, 10)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO qualifier_case_b VALUES (1)")
        .await
        .unwrap();

    let value: i64 = c
        .query_first("SELECT a.id FROM qualifier_case_a AS a")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, 1);
    let wrong_case = c
        .query_drop("SELECT A.id FROM qualifier_case_a AS a")
        .await
        .unwrap_err();
    assert!(matches!(
        wrong_case,
        mysql_async::Error::Server(ref error)
            if error.code == 1054 && error.state == "42S22"
    ));
    assert!(c
        .query_drop("SELECT ELYRA.qualifier_case_a.id FROM elyra.qualifier_case_a")
        .await
        .is_err());
    for invalid in [
        "SELECT garbage.a.id FROM qualifier_case_a AS a",
        "SELECT qualifier_case_a.id FROM qualifier_case_a AS a",
        "SELECT wrong.qualifier_case_a.id FROM qualifier_case_a",
        "SELECT extra.elyra.qualifier_case_a.id FROM qualifier_case_a",
        "SELECT a.id FROM qualifier_case_a AS a
         WHERE EXISTS (
             SELECT 1 FROM qualifier_case_b AS b
             WHERE A.id = b.id
         )",
    ] {
        assert!(
            c.query_drop(invalid).await.is_err(),
            "query succeeded: {invalid}"
        );
    }

    let joined: Vec<(i64, i64)> = c
        .query(
            "SELECT Dup.id, dUP.id
             FROM qualifier_case_a AS Dup
             JOIN qualifier_case_b AS dUP ON Dup.id = dUP.id",
        )
        .await
        .unwrap();
    assert_eq!(joined, [(1, 1)]);

    assert!(c
        .query_drop("UPDATE qualifier_case_a AS a SET A.value = 11 WHERE A.id = 1")
        .await
        .is_err());
    let unchanged: i64 = c
        .query_first("SELECT value FROM qualifier_case_a WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged, 10);

    let derived: i64 = c
        .query_first(
            "SELECT arbitrary.d.id
             FROM (SELECT id FROM qualifier_case_a) AS d",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(derived, 1);
    assert!(c
        .query_drop(
            "SELECT arbitrary.d.*
             FROM (SELECT id FROM qualifier_case_a) AS d",
        )
        .await
        .is_err());

    let cte: i64 = c
        .query_first(
            "WITH case_cte AS (SELECT id FROM qualifier_case_a)
             SELECT elyra.case_cte.id FROM case_cte",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cte, 1);
    assert!(c
        .query_drop(
            "WITH case_cte AS (SELECT id FROM qualifier_case_a)
             SELECT elyra.case_cte.* FROM case_cte",
        )
        .await
        .is_err());
}

#[tokio::test]
async fn column_identifiers_remain_case_insensitive() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE column_case (`MixedCase` INT, `Ünicode` INT, `ẞ` INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO column_case VALUES (7, 13, 19)")
        .await
        .unwrap();

    let row: (i64, i64, i64) = c
        .query_first("SELECT mixedcase, `ünicode`, `ẞ` FROM column_case")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row, (7, 13, 19));
    assert!(c.query_drop("SELECT `ß` FROM column_case").await.is_err());

    c.query_drop(
        "CREATE TABLE unicode_alias_case (
            id INT PRIMARY KEY,
            `Ünicode` INT,
            plain INT
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO unicode_alias_case VALUES
         (1, 1, 30), (2, 1, 21), (3, 2, 10), (4, 3, 1)",
    )
    .await
    .unwrap();

    let ordered_alias: Vec<i64> = c
        .query("SELECT -id AS `İ` FROM unicode_alias_case ORDER BY i")
        .await
        .unwrap();
    assert_eq!(ordered_alias, [-4, -3, -2, -1]);

    let grouped_alias: Vec<(i64, i64)> = c
        .query(
            "SELECT plain % 2 AS `İ`, COUNT(*)
             FROM unicode_alias_case GROUP BY i ORDER BY i",
        )
        .await
        .unwrap();
    assert_eq!(grouped_alias, [(0, 2), (1, 2)]);

    let ordered_output: Vec<i64> = c
        .query(
            "SELECT plain AS `ünicode`
             FROM unicode_alias_case ORDER BY `ünicode`, id",
        )
        .await
        .unwrap();
    assert_eq!(ordered_output, [1, 10, 21, 30]);
}

#[tokio::test]
async fn unicode_column_identifiers_match_across_writes_indexes_and_joins() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE unicode_dml (id INT PRIMARY KEY, `Ünicode` INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO unicode_dml (id, `ünicode`) VALUES (1, 10)")
        .await
        .unwrap();
    c.query_drop("UPDATE unicode_dml SET `ünicode` = 11 WHERE id = 1")
        .await
        .unwrap();
    let invalid_target = c
        .query_drop("UPDATE unicode_dml AS a SET b.`Ünicode` = 13 WHERE a.id = 1")
        .await
        .unwrap_err();
    assert!(matches!(
        invalid_target,
        mysql_async::Error::Server(ref error) if error.code == 1054
    ));
    let invalid_long_target = c
        .query_drop(
            "UPDATE unicode_dml AS a
             SET extra.unicode_dml.a.`Ünicode` = 13 WHERE a.id = 1",
        )
        .await
        .unwrap_err();
    assert!(matches!(
        invalid_long_target,
        mysql_async::Error::Server(ref error) if error.code == 1064
    ));
    let invalid_upsert_target = c
        .query_drop(
            "INSERT INTO unicode_dml VALUES (1, 13)
             ON DUPLICATE KEY UPDATE b.`Ünicode` = 13",
        )
        .await
        .unwrap_err();
    assert!(matches!(
        invalid_upsert_target,
        mysql_async::Error::Server(ref error) if error.code == 1054
    ));

    c.query_drop("CREATE INDEX unicode_idx ON unicode_dml (`ünicode`)")
        .await
        .unwrap();
    let value: i64 = c
        .query_first("SELECT `Ünicode` FROM unicode_dml WHERE `ünicode` = 11")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, 11);
    let filtered_sum: i64 = c
        .query_first("SELECT SUM(id) FROM unicode_dml WHERE `ünicode` = 11")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(filtered_sum, 1);

    c.query_drop("CREATE TABLE unicode_join_left (`Ünicode` INT, left_value INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE unicode_join_right (`ünicode` INT, right_value INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO unicode_join_left VALUES (7, 70)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO unicode_join_right VALUES (7, 700)")
        .await
        .unwrap();

    let using_row: (i64, i64) = c
        .query_first(
            "SELECT l.left_value, r.right_value
             FROM unicode_join_left AS l
             JOIN unicode_join_right AS r USING (`ünicode`)",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(using_row, (70, 700));

    let mut natural = c
        .query_iter("SELECT * FROM unicode_join_left NATURAL JOIN unicode_join_right")
        .await
        .unwrap();
    let names = natural
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, ["Ünicode", "left_value", "right_value"]);
    let rows: Vec<(i64, i64, i64)> = natural.collect().await.unwrap();
    assert_eq!(rows, [(7, 70, 700)]);
}

#[tokio::test]
async fn unicode_column_grants_follow_identifier_case_rules() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;

    root.query_drop("CREATE TABLE unicode_grants (id INT PRIMARY KEY, `Ünicode` INT)")
        .await
        .unwrap();
    root.query_drop("INSERT INTO unicode_grants VALUES (1, 10)")
        .await
        .unwrap();
    root.query_drop("CREATE USER 'unicode_reader' IDENTIFIED BY 'passw0rd'")
        .await
        .unwrap();
    root.query_drop("GRANT SELECT (id, `Ünicode`) ON unicode_grants TO 'unicode_reader'")
        .await
        .unwrap();

    let mut reader = srv.conn_as("unicode_reader", "passw0rd").await;
    let value: i64 = reader
        .query_first("SELECT `ünicode` FROM unicode_grants")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, 10);

    root.query_drop("REVOKE SELECT (`ünicode`) ON unicode_grants FROM 'unicode_reader'")
        .await
        .unwrap();
    assert!(reader
        .query_drop("SELECT `Ünicode` FROM unicode_grants")
        .await
        .is_err());
}

#[tokio::test]
async fn using_join_coalesces_keys_and_keeps_qualified_access() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE using_l (id INT PRIMARY KEY, lval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE using_r (id INT PRIMARY KEY, rval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_l VALUES (1,'L1'),(2,'L2'),(4,'L4')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_r VALUES (1,'R1'),(3,'R3'),(4,'R4')")
        .await
        .unwrap();

    let mut result = c
        .query_iter("SELECT * FROM using_l AS l JOIN using_r AS r USING(id) ORDER BY id")
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "lval", "rval"]);
    let tables: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.table_str().into_owned())
        .collect();
    assert_eq!(tables, ["l", "l", "r"]);
    let rows: Vec<(i64, String, String)> = result.collect().await.unwrap();
    assert_eq!(
        rows,
        [(1, "L1".into(), "R1".into()), (4, "L4".into(), "R4".into())]
    );

    let rows: Vec<(i64, String, Option<String>)> = c
        .query("SELECT * FROM using_l AS l LEFT JOIN using_r AS r USING(id) ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        [
            (1, "L1".into(), Some("R1".into())),
            (2, "L2".into(), None),
            (4, "L4".into(), Some("R4".into())),
        ]
    );

    let mut result = c
        .query_iter("SELECT * FROM using_l AS l RIGHT JOIN using_r AS r USING(id) ORDER BY id")
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "rval", "lval"]);
    let tables: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.table_str().into_owned())
        .collect();
    assert_eq!(tables, ["r", "r", "l"]);
    let rows: Vec<(i64, String, Option<String>)> = result.collect().await.unwrap();
    assert_eq!(
        rows,
        [
            (1, "R1".into(), Some("L1".into())),
            (3, "R3".into(), None),
            (4, "R4".into(), Some("L4".into())),
        ]
    );

    let rows: Vec<(i64, Option<i64>, i64)> = c
        .query(
            "SELECT id AS bare_id, l.id AS left_id, r.id AS right_id
             FROM using_l AS l RIGHT JOIN using_r AS r USING(id)
             ORDER BY r.id",
        )
        .await
        .unwrap();
    assert_eq!(rows, [(1, Some(1), 1), (3, None, 3), (4, Some(4), 4)]);

    let mut result = c
        .query_iter(
            "SELECT l.*, r.*
             FROM using_l AS l LEFT JOIN using_r AS r USING(id)
             ORDER BY l.id",
        )
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "lval", "id", "rval"]);
    let rows: Vec<(i64, String, Option<i64>, Option<String>)> = result.collect().await.unwrap();
    assert_eq!(
        rows,
        [
            (1, "L1".into(), Some(1), Some("R1".into())),
            (2, "L2".into(), None, None),
            (4, "L4".into(), Some(4), Some("R4".into())),
        ]
    );

    let rows: Vec<i64> = c
        .query(
            "SELECT id + 0
             FROM using_l AS l JOIN using_r AS r USING(id)
             GROUP BY id
             ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, [1, 4]);
    let rows: Vec<i64> = c
        .query(
            "SELECT id + COUNT(*)
             FROM using_l AS l JOIN using_r AS r USING(id)
             GROUP BY id
             ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, [2, 5]);

    assert!(c
        .query_drop("SELECT * FROM using_l JOIN using_r USING(missing)")
        .await
        .is_err());
}

#[tokio::test]
async fn natural_join_uses_all_common_columns_and_mysql_star_order() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE natural_l (id INT PRIMARY KEY, code INT, lval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE natural_r (code INT, id INT PRIMARY KEY, rval VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO natural_l VALUES (1,10,'L1'),(2,20,'L2'),(4,40,'L4')")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO natural_r VALUES
         (10,1,'R1'),(30,3,'R3'),(40,4,'R4'),(20,99,'code-only'),(99,2,'id-only')",
    )
    .await
    .unwrap();

    let mut result = c
        .query_iter("SELECT * FROM natural_l AS l NATURAL JOIN natural_r AS r ORDER BY id")
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "code", "lval", "rval"]);
    let rows: Vec<(i64, i64, String, String)> = result.collect().await.unwrap();
    assert_eq!(
        rows,
        [
            (1, 10, "L1".into(), "R1".into()),
            (4, 40, "L4".into(), "R4".into()),
        ]
    );

    let mut result = c
        .query_iter(
            "SELECT *
             FROM natural_l AS l NATURAL JOIN natural_r AS r
             GROUP BY id, code
             ORDER BY id",
        )
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "code", "lval", "rval"]);
    let rows: Vec<(i64, i64, String, String)> = result.collect().await.unwrap();
    assert_eq!(
        rows,
        [
            (1, 10, "L1".into(), "R1".into()),
            (4, 40, "L4".into(), "R4".into()),
        ]
    );

    let mut result = c
        .query_iter("SELECT * FROM natural_l AS l JOIN natural_r AS r USING(code, id) ORDER BY id")
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "code", "lval", "rval"]);
    let rows: Vec<(i64, i64, String, String)> = result.collect().await.unwrap();
    assert_eq!(
        rows,
        [
            (1, 10, "L1".into(), "R1".into()),
            (4, 40, "L4".into(), "R4".into()),
        ]
    );

    let rows: Vec<(i64, i64, String, Option<String>)> = c
        .query("SELECT * FROM natural_l AS l NATURAL LEFT JOIN natural_r AS r ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        [
            (1, 10, "L1".into(), Some("R1".into())),
            (2, 20, "L2".into(), None),
            (4, 40, "L4".into(), Some("R4".into())),
        ]
    );

    let mut result = c
        .query_iter(
            "SELECT * FROM natural_l AS l NATURAL RIGHT JOIN natural_r AS r ORDER BY id, code",
        )
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["code", "id", "rval", "lval"]);
    let rows: Vec<(i64, i64, String, Option<String>)> = result.collect().await.unwrap();
    assert_eq!(
        rows,
        [
            (10, 1, "R1".into(), Some("L1".into())),
            (99, 2, "id-only".into(), None),
            (30, 3, "R3".into(), None),
            (40, 4, "R4".into(), Some("L4".into())),
            (20, 99, "code-only".into(), None),
        ]
    );

    let mut result = c
        .query_iter(
            "SELECT l.*, r.*
             FROM natural_l AS l NATURAL LEFT JOIN natural_r AS r
             ORDER BY l.id",
        )
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "code", "lval", "code", "id", "rval"]);
    type QualifiedNaturalRow = (i64, i64, String, Option<i64>, Option<i64>, Option<String>);
    let rows: Vec<QualifiedNaturalRow> = result.collect().await.unwrap();
    assert_eq!(
        rows,
        [
            (1, 10, "L1".into(), Some(10), Some(1), Some("R1".into())),
            (2, 20, "L2".into(), None, None, None),
            (4, 40, "L4".into(), Some(40), Some(4), Some("R4".into())),
        ]
    );

    c.query_drop("CREATE TABLE natural_x (x INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE natural_y (y INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO natural_x VALUES (1),(2)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO natural_y VALUES (8),(9)")
        .await
        .unwrap();
    let rows: Vec<(i64, i64)> = c
        .query("SELECT * FROM natural_x NATURAL JOIN natural_y ORDER BY x, y")
        .await
        .unwrap();
    assert_eq!(rows, [(1, 8), (1, 9), (2, 8), (2, 9)]);
}

#[tokio::test]
async fn using_and_natural_joins_preserve_quoted_identifier_boundaries() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE `join.left` (`join.key` INT PRIMARY KEY, left_value VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE `join.right` (`join.key` INT PRIMARY KEY, right_value VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE `join.third` (`join.key` INT PRIMARY KEY, third_value VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO `join.left` VALUES (1,'L1'),(2,'L2')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO `join.right` VALUES (1,'R1'),(3,'R3')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO `join.third` VALUES (1,'T1'),(4,'T4')")
        .await
        .unwrap();

    let sql = "SELECT *
               FROM `join.left` AS `left.alias`
               JOIN `join.right` AS `right.alias` USING (`join.key`)
               JOIN `join.third` AS `third.alias` USING (`join.key`)";
    let mut result = c.query_iter(sql).await.unwrap();
    let columns = result.columns_ref();
    let names = columns
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        ["join.key", "left_value", "right_value", "third_value"]
    );
    let tables = columns
        .iter()
        .map(|column| column.table_str().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        tables,
        ["left.alias", "left.alias", "right.alias", "third.alias"]
    );
    let rows: Vec<(i64, String, String, String)> = result.collect().await.unwrap();
    assert_eq!(rows, [(1, "L1".into(), "R1".into(), "T1".into())]);

    let qualified: Vec<(i64, i64)> = c
        .query(
            "SELECT `left.alias`.`join.key`, `right.alias`.`join.key`
             FROM `join.left` AS `left.alias`
             JOIN `join.right` AS `right.alias` USING (`join.key`)",
        )
        .await
        .unwrap();
    assert_eq!(qualified, [(1, 1)]);

    let natural: Vec<(i64, String, String)> = c
        .query(
            "SELECT *
             FROM `join.left` AS `left.alias`
             NATURAL JOIN `join.right` AS `right.alias`",
        )
        .await
        .unwrap();
    assert_eq!(natural, [(1, "L1".into(), "R1".into())]);
}

#[tokio::test]
async fn using_join_visibility_survives_later_on_and_cross_joins() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE mix_a (id INT PRIMARY KEY, aval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE mix_b (id INT PRIMARY KEY, bval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE mix_c (id INT PRIMARY KEY, cval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE mix_d (id INT PRIMARY KEY, dval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO mix_a VALUES (1,'A1'),(2,'A2')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO mix_b VALUES (1,'B1'),(2,'B2')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO mix_c VALUES (1,'C1'),(3,'C3')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO mix_d VALUES (1,'D1'),(2,'D2'),(3,'D3')")
        .await
        .unwrap();

    let mut result = c
        .query_iter(
            "SELECT *
             FROM mix_a AS a
             JOIN mix_b AS b USING(id)
             JOIN mix_c AS c ON c.id = a.id",
        )
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "aval", "bval", "id", "cval"]);
    let rows: Vec<(i64, String, String, i64, String)> = result.collect().await.unwrap();
    assert_eq!(rows, [(1, "A1".into(), "B1".into(), 1, "C1".into())]);

    let rows: Vec<(i64, i64, i64)> = c
        .query(
            "SELECT a.id, b.id, c.id
             FROM mix_a AS a
             JOIN mix_b AS b USING(id)
             JOIN mix_c AS c ON c.id = a.id",
        )
        .await
        .unwrap();
    assert_eq!(rows, [(1, 1, 1)]);

    let err = c
        .query_drop(
            "SELECT id
             FROM mix_a AS a
             JOIN mix_b AS b USING(id)
             JOIN mix_c AS c ON c.id = a.id",
        )
        .await
        .unwrap_err();
    assert!(err.to_string().to_ascii_lowercase().contains("ambiguous"));
    let err = c
        .query_drop(
            "SELECT *
             FROM mix_a AS a
             JOIN mix_b AS b USING(id)
             JOIN mix_c AS c ON c.id = a.id
             JOIN mix_d AS d USING(id)",
        )
        .await
        .unwrap_err();
    assert!(err.to_string().to_ascii_lowercase().contains("ambiguous"));

    let mut result = c
        .query_iter(
            "SELECT *
             FROM mix_a AS a
             JOIN mix_b AS b USING(id)
             CROSS JOIN mix_c AS c
             WHERE a.id = 1 AND c.id = 3",
        )
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "aval", "bval", "id", "cval"]);
    let rows: Vec<(i64, String, String, i64, String)> = result.collect().await.unwrap();
    assert_eq!(rows, [(1, "A1".into(), "B1".into(), 3, "C3".into())]);
    let rows: Vec<(i64, i64, i64)> = c
        .query(
            "SELECT a.id, b.id, c.id
             FROM mix_a AS a
             JOIN mix_b AS b USING(id)
             CROSS JOIN mix_c AS c
             WHERE a.id = 1 AND c.id = 3",
        )
        .await
        .unwrap();
    assert_eq!(rows, [(1, 1, 3)]);
    let err = c
        .query_drop(
            "SELECT id
             FROM mix_a AS a
             JOIN mix_b AS b USING(id)
             CROSS JOIN mix_c AS c",
        )
        .await
        .unwrap_err();
    assert!(err.to_string().to_ascii_lowercase().contains("ambiguous"));
    let err = c
        .query_drop(
            "SELECT *
             FROM mix_a AS a
             JOIN mix_b AS b USING(id)
             CROSS JOIN mix_c AS c
             JOIN mix_d AS d USING(id)",
        )
        .await
        .unwrap_err();
    assert!(err.to_string().to_ascii_lowercase().contains("ambiguous"));

    let mut result = c
        .query_iter(
            "SELECT *
             FROM mix_a AS a
             JOIN mix_b AS b USING(id)
             JOIN mix_c AS c ON c.id = a.id
             GROUP BY a.id, c.id",
        )
        .await
        .unwrap();
    let names: Vec<String> = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    assert_eq!(names, ["id", "aval", "bval", "id", "cval"]);
    let rows: Vec<(i64, String, String, i64, String)> = result.collect().await.unwrap();
    assert_eq!(rows, [(1, "A1".into(), "B1".into(), 1, "C1".into())]);
}

#[tokio::test]
async fn native_prepared_using_wildcard_metadata_matches_runtime_shape() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE prep_using_l (id INT PRIMARY KEY, lval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE prep_using_r (id INT PRIMARY KEY, rval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO prep_using_l VALUES (1,'L1')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO prep_using_r VALUES (1,'R1')")
        .await
        .unwrap();

    // Run this test with ELYRASQL_STMT_DESCRIBE=1 to exercise static PREPARE
    // metadata. The execute-time result has one coalesced key, not both physical
    // key columns.
    let mut result = c
        .exec_iter(
            "SELECT *
             FROM prep_using_l AS l JOIN prep_using_r AS r USING(id)",
            (),
        )
        .await
        .unwrap();
    let columns = result.columns_ref();
    let names = columns
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect::<Vec<_>>();
    let tables = columns
        .iter()
        .map(|column| column.table_str().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, ["id", "lval", "rval"]);
    assert_eq!(tables, ["l", "l", "r"]);
    let rows: Vec<(i64, String, String)> = result.collect().await.unwrap();
    assert_eq!(rows, [(1, "L1".into(), "R1".into())]);
}

#[tokio::test]
async fn using_join_fast_paths_validate_bare_on_references_for_ambiguity() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE on_using_a (id INT PRIMARY KEY, label VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE on_using_b (id INT PRIMARY KEY, label VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE on_using_c (id INT PRIMARY KEY, label VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO on_using_a VALUES (1,'same')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO on_using_b VALUES (1,'same')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO on_using_c VALUES (1,'same')")
        .await
        .unwrap();

    let error = c
        .query_drop(
            "SELECT *
             FROM on_using_a AS a
             NATURAL JOIN on_using_b AS b
             JOIN on_using_c AS c ON label = c.label",
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().to_ascii_lowercase().contains("ambiguous"),
        "{error:?}"
    );

    let rows: Vec<(String, String)> = c
        .query(
            "SELECT a.label, c.label
             FROM on_using_a AS a
             NATURAL JOIN on_using_b AS b
             JOIN on_using_c AS c ON a.label = c.label",
        )
        .await
        .unwrap();
    assert_eq!(rows, [("same".into(), "same".into())]);

    c.query_drop(
        "CREATE TABLE on_using_indexed (
             label VARCHAR(8) PRIMARY KEY,
             payload VARCHAR(8)
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO on_using_indexed VALUES ('same','indexed')")
        .await
        .unwrap();
    let error = c
        .query_drop(
            "SELECT *
             FROM on_using_a AS a
             NATURAL JOIN on_using_b AS b
             JOIN on_using_indexed AS i ON label = i.label",
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().to_ascii_lowercase().contains("ambiguous"),
        "indexed NLJ must reject the same ambiguous ON reference: {error:?}"
    );
    let rows: Vec<(String, String)> = c
        .query(
            "SELECT a.label, i.payload
             FROM on_using_a AS a
             NATURAL JOIN on_using_b AS b
             JOIN on_using_indexed AS i ON a.label = i.label",
        )
        .await
        .unwrap();
    assert_eq!(rows, [("same".into(), "indexed".into())]);

    let count: i64 = c
        .query_first(
            "SELECT COUNT(*)
             FROM on_using_a AS a
             JOIN on_using_indexed AS i ON CURRENT_DATE IS NOT NULL",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn natural_join_bare_coalesced_key_correlates_as_one_outer_column() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE corr_natural_l (
             id INT PRIMARY KEY,
             label VARCHAR(8) COLLATE utf8mb4_general_ci
         )",
    )
    .await
    .unwrap();
    c.query_drop(
        "CREATE TABLE corr_natural_r (
             id INT PRIMARY KEY,
             label VARCHAR(8) COLLATE utf8mb4_bin
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO corr_natural_l VALUES (1,'same')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO corr_natural_r VALUES (1,'same')")
        .await
        .unwrap();

    let rows: Vec<(String, String)> = c
        .query(
            "SELECT label, (SELECT label)
             FROM corr_natural_l AS l NATURAL JOIN corr_natural_r AS r",
        )
        .await
        .unwrap();
    assert_eq!(rows, [("same".into(), "same".into())]);

    c.query_drop("CREATE TABLE corr_natural_c (id INT PRIMARY KEY, label VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO corr_natural_c VALUES (1,'same')")
        .await
        .unwrap();
    let error = c
        .query_drop(
            "SELECT (SELECT label)
             FROM corr_natural_l AS l
             NATURAL JOIN corr_natural_r AS r
             JOIN corr_natural_c AS c ON l.id = c.id",
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().to_ascii_lowercase().contains("ambiguous"),
        "{error:?}"
    );
}

#[tokio::test]
async fn natural_join_bare_coalesced_key_correlates_in_filters() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE corr_filter_l (id INT PRIMARY KEY, label VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE corr_filter_r (id INT PRIMARY KEY, label VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO corr_filter_l VALUES (1,'same'),(2,'other')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO corr_filter_r VALUES (1,'same'),(2,'other')")
        .await
        .unwrap();

    for sql in [
        "SELECT id FROM corr_filter_l AS l NATURAL JOIN corr_filter_r AS r
         WHERE (SELECT label) = 'same'",
        "SELECT id FROM corr_filter_l AS l NATURAL JOIN corr_filter_r AS r
         WHERE EXISTS (SELECT 1 WHERE label = 'same')",
        "SELECT id FROM corr_filter_l AS l NATURAL JOIN corr_filter_r AS r
         WHERE 1 IN (SELECT 1 WHERE label = 'same')",
    ] {
        let rows: Vec<i64> = c
            .query(sql)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
        assert_eq!(rows, [1], "{sql}");
    }

    c.query_drop("CREATE TABLE corr_filter_local (marker INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO corr_filter_local VALUES (1)")
        .await
        .unwrap();
    let rows: Vec<i64> = c
        .query(
            "SELECT id
             FROM corr_filter_l AS l NATURAL JOIN corr_filter_r AS r
             WHERE EXISTS (
                 SELECT 1 FROM corr_filter_local WHERE marker = 1
             )
             ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, [1, 2]);

    c.query_drop("CREATE TABLE corr_filter_c (id INT PRIMARY KEY, label VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO corr_filter_c VALUES (1,'same')")
        .await
        .unwrap();
    let error = c
        .query_drop(
            "SELECT *
             FROM corr_filter_l AS l
             NATURAL JOIN corr_filter_r AS r
             JOIN corr_filter_c AS c ON l.id = c.id
             WHERE EXISTS (SELECT 1 WHERE label = 'same')",
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().to_ascii_lowercase().contains("ambiguous"),
        "{error:?}"
    );
}

#[tokio::test]
async fn quoted_dotted_coalesced_keys_correlate_without_capturing_qualified_refs() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE corr_dot_l (
             `dot.key` VARCHAR(8) PRIMARY KEY,
             left_value VARCHAR(8)
         )",
    )
    .await
    .unwrap();
    c.query_drop(
        "CREATE TABLE corr_dot_r (
             `dot.key` VARCHAR(8) PRIMARY KEY,
             right_value VARCHAR(8)
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO corr_dot_l VALUES ('same','left'),('other','left2')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO corr_dot_r VALUES ('same','right'),('other','right2')")
        .await
        .unwrap();

    let rows: Vec<(String, String)> = c
        .query(
            "SELECT `dot.key`, (SELECT `dot.key`)
             FROM corr_dot_l AS l NATURAL JOIN corr_dot_r AS r
             ORDER BY `dot.key`",
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        [
            ("other".into(), "other".into()),
            ("same".into(), "same".into()),
        ]
    );

    let rows: Vec<String> = c
        .query(
            "SELECT `dot.key`
             FROM corr_dot_l AS l NATURAL JOIN corr_dot_r AS r
             WHERE EXISTS (SELECT 1 WHERE `dot.key` = 'same')",
        )
        .await
        .unwrap();
    assert_eq!(rows, ["same"]);

    c.query_drop(
        "SELECT (SELECT dot.key)
             FROM corr_dot_l AS l NATURAL JOIN corr_dot_r AS r",
    )
    .await
    .unwrap_err();
}

#[tokio::test]
async fn multi_key_using_preserves_sql_coercion_and_collation_semantics() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE typed_l (id INT, code INT, lval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE typed_r (id VARCHAR(8), code INT, rval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO typed_l VALUES (5,7,'L5'),(NULL,8,'LN')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO typed_r VALUES ('5',7,'R5'),(NULL,8,'RN')")
        .await
        .unwrap();
    let rows: Vec<(i64, String, String, String)> = c
        .query(
            "SELECT l.id, r.id, l.lval, r.rval
             FROM typed_l AS l JOIN typed_r AS r USING(id, code)",
        )
        .await
        .unwrap();
    assert_eq!(rows, [(5, "5".into(), "L5".into(), "R5".into())]);

    c.query_drop("CREATE TABLE decimal_l (bucket INT, amount DECIMAL(10,2))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE decimal_r (bucket INT, amount INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO decimal_l VALUES (1,5.00),(2,NULL)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO decimal_r VALUES (1,5),(2,NULL)")
        .await
        .unwrap();
    let count: Option<i64> = c
        .query_first(
            "SELECT COUNT(*)
             FROM decimal_l AS l JOIN decimal_r AS r USING(bucket, amount)",
        )
        .await
        .unwrap();
    assert_eq!(count, Some(1));

    c.query_drop("CREATE TABLE null_l (id INT, code INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE null_r (id INT, code INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO null_l VALUES (NULL,1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO null_r VALUES (NULL,1)")
        .await
        .unwrap();
    let count: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM null_l JOIN null_r USING(id, code)")
        .await
        .unwrap();
    assert_eq!(count, Some(0));

    c.query_drop(
        "CREATE TABLE coll_l (
             grp INT,
             label VARCHAR(8) COLLATE utf8mb4_general_ci
         )",
    )
    .await
    .unwrap();
    c.query_drop(
        "CREATE TABLE coll_r (
             grp INT,
             label VARCHAR(8) COLLATE utf8mb4_bin
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO coll_l VALUES (1,'X'),(2,'x')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO coll_r VALUES (1,'X'),(2,'X'),(3,'x')")
        .await
        .unwrap();
    let rows: Vec<(i64, String, String)> = c
        .query(
            "SELECT l.grp, l.label, r.label
             FROM coll_l AS l JOIN coll_r AS r USING(grp, label)",
        )
        .await
        .unwrap();
    assert_eq!(rows, [(1, "X".into(), "X".into())]);

    let mut result = c
        .query_iter(
            "SELECT label, COUNT(*) AS n
             FROM coll_l AS l RIGHT JOIN coll_r AS r USING(grp, label)
             GROUP BY label
             ORDER BY label",
        )
        .await
        .unwrap();
    let columns = result.columns_ref();
    assert_eq!(columns[0].table_str(), "r");
    assert_eq!(columns[1].table_str(), "");
    let rows: Vec<(String, i64)> = result.collect().await.unwrap();
    assert_eq!(rows, [("X".into(), 2), ("x".into(), 1)]);

    let rows: Vec<String> = c
        .query(
            "SELECT DISTINCT label
             FROM coll_l AS l RIGHT JOIN coll_r AS r USING(grp, label)
             GROUP BY label
             ORDER BY label DESC",
        )
        .await
        .unwrap();
    assert_eq!(rows, ["x", "X"]);
}

#[tokio::test]
async fn coercive_composite_using_and_natural_joins_keep_binary_collation() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE coercive_coll_l (
             id INT,
             label VARCHAR(8) COLLATE utf8mb4_general_ci,
             lval VARCHAR(8)
         )",
    )
    .await
    .unwrap();
    c.query_drop(
        "CREATE TABLE coercive_coll_r (
             id VARCHAR(8),
             label VARCHAR(8) COLLATE utf8mb4_bin,
             rval VARCHAR(8)
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO coercive_coll_l VALUES (5,'x','lower'),(6,'X','exact')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO coercive_coll_r VALUES ('5','X','wrong'),('6','X','right')")
        .await
        .unwrap();

    let using_rows: Vec<(i64, String, String, String)> = c
        .query(
            "SELECT l.id, l.label, l.lval, r.rval
             FROM coercive_coll_l AS l
             JOIN coercive_coll_r AS r USING(id, label)
             ORDER BY l.id",
        )
        .await
        .unwrap();
    assert_eq!(
        using_rows,
        [(6, "X".into(), "exact".into(), "right".into())]
    );

    let natural_rows: Vec<(i64, String, String, String)> = c
        .query(
            "SELECT l.id, l.label, l.lval, r.rval
             FROM coercive_coll_l AS l
             NATURAL JOIN coercive_coll_r AS r
             ORDER BY l.id",
        )
        .await
        .unwrap();
    assert_eq!(natural_rows, using_rows);
}

#[tokio::test]
async fn chained_using_and_natural_fallbacks_resolve_keys_per_side() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE chain_int_a (id INT, aval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE chain_int_b (id INT, bval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE chain_text_c (id VARCHAR(8), cval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO chain_int_a VALUES (5,'A5'),(6,'A6')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO chain_int_b VALUES (5,'B5'),(6,'B6')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO chain_text_c VALUES ('5','C5'),('7','C7')")
        .await
        .unwrap();

    let using_rows: Vec<(i64, String, String, String)> = c
        .query(
            "SELECT id, a.aval, b.bval, c.cval
             FROM chain_int_a AS a
             JOIN chain_int_b AS b USING(id)
             JOIN chain_text_c AS c USING(id)",
        )
        .await
        .unwrap();
    assert_eq!(using_rows, [(5, "A5".into(), "B5".into(), "C5".into())]);

    let natural_rows: Vec<(i64, String, String, String)> = c
        .query(
            "SELECT id, a.aval, b.bval, c.cval
             FROM chain_int_a AS a
             NATURAL JOIN chain_int_b AS b
             NATURAL JOIN chain_text_c AS c",
        )
        .await
        .unwrap();
    assert_eq!(natural_rows, using_rows);

    c.query_drop("CREATE TABLE chain_float_a (id DOUBLE, aval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE chain_float_b (id DOUBLE, bval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE chain_float_c (id DOUBLE, cval VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO chain_float_a VALUES (1.5,'A1'),(2.5,'A2')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO chain_float_b VALUES (1.5,'B1'),(2.5,'B2')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO chain_float_c VALUES (1.5,'C1'),(3.5,'C3')")
        .await
        .unwrap();

    let using_float_rows: Vec<(f64, String, String, String)> = c
        .query(
            "SELECT id, a.aval, b.bval, c.cval
             FROM chain_float_a AS a
             JOIN chain_float_b AS b USING(id)
             JOIN chain_float_c AS c USING(id)",
        )
        .await
        .unwrap();
    assert_eq!(
        using_float_rows,
        [(1.5, "A1".into(), "B1".into(), "C1".into())]
    );

    let natural_float_rows: Vec<(f64, String, String, String)> = c
        .query(
            "SELECT id, a.aval, b.bval, c.cval
             FROM chain_float_a AS a
             NATURAL JOIN chain_float_b AS b
             NATURAL JOIN chain_float_c AS c",
        )
        .await
        .unwrap();
    assert_eq!(natural_float_rows, using_float_rows);
}

#[tokio::test]
async fn nested_derived_joins_preserve_binary_collation() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE nested_coll_source (
             label VARCHAR(8) COLLATE utf8mb4_bin,
             lval VARCHAR(8)
         )",
    )
    .await
    .unwrap();
    c.query_drop(
        "CREATE TABLE nested_coll_partner (
             label VARCHAR(8) COLLATE utf8mb4_general_ci,
             rval VARCHAR(8)
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO nested_coll_source VALUES ('x','wrong'),('X','exact')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO nested_coll_partner VALUES ('X','right')")
        .await
        .unwrap();

    let using_rows: Vec<(String, String, String)> = c
        .query(
            "SELECT d.label, d.lval, p.rval
             FROM (
                 SELECT inner_d.label, inner_d.lval
                 FROM (
                     SELECT label, lval FROM nested_coll_source
                 ) AS inner_d
             ) AS d
             JOIN nested_coll_partner AS p USING(label)",
        )
        .await
        .unwrap();
    assert_eq!(using_rows, [("X".into(), "exact".into(), "right".into())]);

    let natural_rows: Vec<(String, String, String)> = c
        .query(
            "SELECT d.label, d.lval, p.rval
             FROM (
                 SELECT inner_d.label, inner_d.lval
                 FROM (
                     SELECT label, lval FROM nested_coll_source
                 ) AS inner_d
             ) AS d
             NATURAL JOIN nested_coll_partner AS p",
        )
        .await
        .unwrap();
    assert_eq!(natural_rows, using_rows);
}

#[tokio::test]
async fn correlated_exists_preserves_inner_bare_columns() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE lists (id INT PRIMARY KEY, owner_id INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE levels (id INT PRIMARY KEY, list_id INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO lists VALUES (10, 1), (20, 2)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO levels VALUES (20, 10), (30, 20)")
        .await
        .unwrap();

    let rows: Vec<i64> = c
        .query(
            "SELECT id FROM lists WHERE owner_id = 1 AND EXISTS (\
             SELECT * FROM levels WHERE lists.id = levels.list_id AND id = 20)",
        )
        .await
        .unwrap();
    assert_eq!(rows, [10]);
}

#[tokio::test]
async fn nested_correlation_resolves_missing_inner_columns_from_outer_scope() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE contacts (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE items (\
         id INT PRIMARY KEY, contact_id INT, kind VARCHAR(8), target_id INT)",
    )
    .await
    .unwrap();
    c.query_drop("CREATE TABLE targets (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO contacts VALUES (1), (2)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO items VALUES (10, 1, 'match', 100), (20, 2, 'other', 200)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO targets VALUES (100), (200)")
        .await
        .unwrap();

    let rows: Vec<i64> = c
        .query(
            "SELECT id FROM contacts WHERE EXISTS (\
             SELECT * FROM items WHERE contacts.id = items.contact_id AND EXISTS (\
             SELECT * FROM targets WHERE items.target_id = targets.id \
             AND kind = 'match' AND target_id = 100))",
        )
        .await
        .unwrap();
    assert_eq!(rows, [1]);
}

#[tokio::test]
async fn correlated_join_preserves_shadowed_inner_qualifiers() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE entries (id INT PRIMARY KEY, category_id INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE links (id INT PRIMARY KEY, entry_id INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO entries VALUES (10, 7), (20, 7), (30, 8)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO links VALUES (1, 10), (2, 20), (3, 30)")
        .await
        .unwrap();

    let rows: Vec<i64> = c
        .query(
            "SELECT links.id FROM links \
             LEFT JOIN entries ON entries.id = links.entry_id \
             WHERE EXISTS (SELECT * FROM entries \
             WHERE links.entry_id = entries.id AND category_id = 7) \
             ORDER BY links.id",
        )
        .await
        .unwrap();
    assert_eq!(rows, [1, 2]);
}

#[tokio::test]
async fn correlated_null_equality_does_not_enter_index_key_encoding() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE parents (id INT PRIMARY KEY, child_id INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE children (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO parents VALUES (1, NULL), (2, 20)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO children VALUES (20)")
        .await
        .unwrap();

    let rows: Vec<i64> = c
        .query(
            "SELECT id FROM parents WHERE EXISTS (\
             SELECT * FROM children WHERE parents.child_id = children.id)",
        )
        .await
        .unwrap();
    assert_eq!(rows, [2]);
}

#[tokio::test]
async fn correlated_scalar_subquery_alias_can_order_rows() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE records (id INT PRIMARY KEY, active INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE record_logs (id INT PRIMARY KEY, record_id INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO records VALUES (1, 1), (2, 1), (3, 0)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO record_logs VALUES (10, 1), (11, 1), (12, 2)")
        .await
        .unwrap();

    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT records.id, (SELECT COUNT(*) FROM record_logs \
             WHERE record_logs.record_id = records.id) AS log_count \
             FROM records WHERE active = 1 ORDER BY log_count, records.id",
        )
        .await
        .unwrap();
    assert_eq!(rows, [(2, 1), (1, 2)]);
}

#[tokio::test]
async fn prepared_correlated_projection_preserves_unsigned_metadata() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE count_parents (id BIGINT UNSIGNED PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE count_children (
            id BIGINT UNSIGNED PRIMARY KEY,
            parent_id BIGINT UNSIGNED,
            deleted_at DATETIME NULL
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO count_parents VALUES (396208)")
        .await
        .unwrap();

    let row: Option<(u64, i64)> = c
        .exec_first(
            "SELECT id,
                    (SELECT COUNT(*)
                     FROM count_children
                     WHERE count_parents.id = count_children.parent_id
                       AND count_children.deleted_at IS NULL) AS child_count
             FROM count_parents
             WHERE count_parents.id IN (?)",
            (396208_u64,),
        )
        .await
        .unwrap();
    assert_eq!(row, Some((396208, 0)));
}

#[tokio::test]
async fn correlated_filter_can_feed_join_aggregation() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE aggregate_parents (
            id INT PRIMARY KEY,
            scope_id INT,
            deleted_at DATETIME NULL
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "CREATE TABLE aggregate_records (
            id INT PRIMARY KEY,
            parent_id INT,
            item_id INT,
            deleted_at DATETIME NULL
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "CREATE TABLE aggregate_items (
            id INT PRIMARY KEY,
            name VARCHAR(16)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO aggregate_parents VALUES (1, 7, NULL), (2, 8, NULL)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO aggregate_items VALUES (10, 'Zebra'), (20, 'Apple')")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO aggregate_records VALUES
         (100, 1, 10, NULL), (101, 1, 20, NULL), (102, 2, 10, NULL)",
    )
    .await
    .unwrap();

    let count: Option<i64> = c
        .exec_first(
            "SELECT COUNT(*) AS aggregate_count
             FROM aggregate_records
             INNER JOIN aggregate_items
                 ON aggregate_items.id = aggregate_records.item_id
             WHERE EXISTS (
                 SELECT * FROM aggregate_parents
                 WHERE aggregate_records.parent_id = aggregate_parents.id
                   AND scope_id = ?
                   AND aggregate_parents.deleted_at IS NULL
             )
             AND aggregate_records.deleted_at IS NULL",
            (7,),
        )
        .await
        .unwrap();
    assert_eq!(count, Some(2));

    let grouped_sql = "SELECT aggregate_records.item_id,
                aggregate_items.name AS item_name,
                COUNT(*) AS record_count
         FROM aggregate_records
         INNER JOIN aggregate_items
             ON aggregate_items.id = aggregate_records.item_id
         WHERE EXISTS (
             SELECT * FROM aggregate_parents
             WHERE aggregate_records.parent_id = aggregate_parents.id
               AND scope_id = ?
               AND aggregate_parents.deleted_at IS NULL
         )
         AND aggregate_records.deleted_at IS NULL
         GROUP BY aggregate_records.item_id, aggregate_items.name
         ORDER BY aggregate_items.name";
    let mut result = c.exec_iter(grouped_sql, (7,)).await.unwrap();
    let columns = result.columns().unwrap();
    let names = columns
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, ["item_id", "item_name", "record_count"]);
    let grouped: Vec<(i64, String, i64)> = result.collect().await.unwrap();
    assert_eq!(grouped, [(20, "Apple".into(), 1), (10, "Zebra".into(), 1)]);
}

#[tokio::test]
async fn joined_correlated_projection_expands_qualified_wildcard() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE parents (id INT PRIMARY KEY, label VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE links (parent_id INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE children (id INT PRIMARY KEY, parent_id INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO parents VALUES (1, 'one')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO links VALUES (1)").await.unwrap();
    c.query_drop("INSERT INTO children VALUES (10, 1), (11, 1)")
        .await
        .unwrap();

    let rows: Vec<(i64, String, i64, i64)> = c
        .query(
            "SELECT parents.*, (SELECT COUNT(*) FROM children \
             WHERE children.parent_id = parents.id) AS child_count, \
             links.parent_id AS pivot_id FROM parents \
             INNER JOIN links ON parents.id = links.parent_id",
        )
        .await
        .unwrap();
    assert_eq!(rows, [(1, "one".into(), 2, 1)]);
}

#[tokio::test]
async fn non_strict_sql_mode_coerces_invalid_integer_text() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE mode_values (
            id INT PRIMARY KEY,
            value INT,
            unsigned_value BIGINT UNSIGNED
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "SET NAMES 'utf8mb4' COLLATE 'utf8mb4_unicode_ci', \
         SESSION sql_mode='NO_ENGINE_SUBSTITUTION'",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO mode_values VALUES (1, '{\"name\":\"row\"}', '')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO mode_values VALUES (2, '123.5tail', '456.5tail')")
        .await
        .unwrap();
    c.exec_drop(
        "INSERT INTO mode_values VALUES (?, ?, ?)",
        (3, "112.5", "137.5"),
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO mode_values VALUES (4, -112.5, -112.5)")
        .await
        .unwrap();
    let values: Vec<(i64, u64)> = c
        .query("SELECT value, unsigned_value FROM mode_values ORDER BY id")
        .await
        .unwrap();
    assert_eq!(values, [(0, 0), (124, 457), (113, 138), (-113, 0)]);

    let count: i64 = c
        .query_first("SELECT COUNT(*) FROM mode_values WHERE value = 'Channel1'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 1);

    c.query_drop("SET SESSION sql_mode='STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'")
        .await
        .unwrap();
    assert!(c
        .query_drop("INSERT INTO mode_values VALUES (5, 'invalid', 'invalid')")
        .await
        .is_err());
    assert!(c
        .query_drop("INSERT INTO mode_values VALUES (6, 1, '')")
        .await
        .is_err());
}

#[tokio::test]
async fn non_strict_sql_mode_coerces_invalid_temporal_text() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE temporal_values (id INT PRIMARY KEY, d DATE, dt DATETIME, tm TIME)")
        .await
        .unwrap();
    c.query_drop("SET SESSION sql_mode='NO_ENGINE_SUBSTITUTION'")
        .await
        .unwrap();
    c.query_drop("INSERT INTO temporal_values VALUES (1, '', '', '')")
        .await
        .unwrap();

    let row: (String, String, String) = c
        .query_first("SELECT d, dt, tm FROM temporal_values WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row,
        (
            "0000-00-00".into(),
            "0000-00-00 00:00:00".into(),
            "00:00:00".into(),
        )
    );

    // The engine retains non-strict zero dates as sentinel text. With native
    // temporal metadata, a prepared result must encode those sentinels in the
    // binary temporal form rather than closing the connection or sending a
    // string value under a DATE/DATETIME descriptor.
    let binary_rows: Vec<mysql_async::Row> = c
        .exec("SELECT d, dt, tm FROM temporal_values WHERE id = ?", (1,))
        .await
        .unwrap();
    let binary = binary_rows.first().unwrap();
    assert!(matches!(
        binary.as_ref(0),
        Some(mysql_async::Value::Date(0, 0, 0, 0, 0, 0, 0))
    ));
    assert!(matches!(
        binary.as_ref(1),
        Some(mysql_async::Value::Date(0, 0, 0, 0, 0, 0, 0))
    ));
    assert!(matches!(
        binary.as_ref(2),
        Some(mysql_async::Value::Time(false, 0, 0, 0, 0, 0))
    ));

    c.query_drop("SET SESSION sql_mode='STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'")
        .await
        .unwrap();
    assert!(c
        .query_drop("INSERT INTO temporal_values VALUES (2, '', '', '')")
        .await
        .is_err());
}

/// Join followed by GROUP BY over an indexed partner -- exercises the streaming
/// index nested-loop aggregation path (bounded memory) and must produce exactly
/// the same result as the materialising join.
#[tokio::test]
async fn join_group_by_streaming() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE dim (id INT PRIMARY KEY, category VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE facts (id INT PRIMARY KEY, dim_id INT, amount INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dim VALUES (1,'A'),(2,'B'),(3,'A')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO facts VALUES (1,1,10),(2,1,20),(3,2,5),(4,3,7),(5,2,15),(6,1,3)")
        .await
        .unwrap();

    // category A = dim {1,3}: facts 1,2,6 (10,20,3) + fact 4 (7) => count 4, sum 40
    // category B = dim {2}:   facts 3,5 (5,15)               => count 2, sum 20
    let mut rows: Vec<(String, i64, i64)> = c
        .query(
            "SELECT d.category, COUNT(*), SUM(f.amount) \
             FROM facts f JOIN dim d ON f.dim_id = d.id \
             GROUP BY d.category",
        )
        .await
        .unwrap();
    rows.sort();
    assert_eq!(rows, vec![("A".into(), 4, 40), ("B".into(), 2, 20)]);

    // WHERE (pushed through the join) + GROUP BY
    let mut rows: Vec<(String, i64, i64)> = c
        .query(
            "SELECT d.category, COUNT(*), SUM(f.amount) \
             FROM facts f JOIN dim d ON f.dim_id = d.id \
             WHERE f.amount >= 10 GROUP BY d.category",
        )
        .await
        .unwrap();
    rows.sort();
    assert_eq!(rows, vec![("A".into(), 2, 30), ("B".into(), 1, 15)]);

    // HAVING + ORDER BY over the grouped output
    let rows: Vec<(String, i64)> = c
        .query(
            "SELECT d.category, COUNT(*) c \
             FROM facts f JOIN dim d ON f.dim_id = d.id \
             GROUP BY d.category HAVING COUNT(*) > 2 ORDER BY d.category",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![("A".into(), 4)]);
}

/// INNER comma-joins (`FROM a, b WHERE a.k = b.k`) are normalized to a JOIN
/// chain, so they stream (ORDER BY / GROUP BY) like explicit joins. [ESQL-6]
#[tokio::test]
async fn comma_join_streaming() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE ord (id INT PRIMARY KEY, cust INT, amt INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE cust (id INT PRIMARY KEY, name VARCHAR(8), reg_id INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE reg (id INT PRIMARY KEY, r VARCHAR(4))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO reg VALUES (10,'N'),(20,'S')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO cust VALUES (1,'A',10),(2,'B',20)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO ord VALUES (1,1,100),(2,2,50),(3,1,80)")
        .await
        .unwrap();

    // comma join + ORDER BY
    let rows: Vec<(i64, String, i64)> = c
        .query("SELECT ord.id, cust.name, ord.amt FROM ord, cust WHERE ord.cust = cust.id ORDER BY ord.amt DESC")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, "A".into(), 100),
            (3, "A".into(), 80),
            (2, "B".into(), 50)
        ]
    );

    // comma join + GROUP BY
    let mut g: Vec<(String, i64)> = c
        .query("SELECT cust.name, SUM(ord.amt) FROM ord, cust WHERE ord.cust = cust.id GROUP BY cust.name")
        .await
        .unwrap();
    g.sort();
    assert_eq!(g, vec![("A".into(), 180), ("B".into(), 50)]);

    // three-table comma join
    let rows: Vec<(i64, String)> = c
        .query("SELECT ord.id, reg.r FROM ord, cust, reg WHERE ord.cust = cust.id AND cust.reg_id = reg.id ORDER BY ord.id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![(1, "N".into()), (2, "S".into()), (3, "N".into())]
    );
}

/// Three-table (left-deep) join streams for both ORDER BY and GROUP BY via the
/// chained hash-join. [ESQL-6]
#[tokio::test]
async fn three_table_join_streaming() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE fct (id INT PRIMARY KEY, d1 INT, d2 INT, amt INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE dm1 (id INT PRIMARY KEY, name VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE dm2 (id INT PRIMARY KEY, region VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dm1 VALUES (1,'A'),(2,'B')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dm2 VALUES (10,'N'),(20,'S')")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO fct VALUES (1,1,10,100),(2,2,20,50),(3,1,20,80),(4,2,10,120),(5,1,10,30)",
    )
    .await
    .unwrap();

    // GROUP BY over the 3-table join
    let mut g: Vec<(String, String, i64, i64)> = c
        .query(
            "SELECT d1.name, d2.region, COUNT(*), SUM(f.amt) \
             FROM fct f JOIN dm1 d1 ON f.d1 = d1.id JOIN dm2 d2 ON f.d2 = d2.id \
             GROUP BY d1.name, d2.region",
        )
        .await
        .unwrap();
    g.sort();
    assert_eq!(
        g,
        vec![
            ("A".into(), "N".into(), 2, 130),
            ("A".into(), "S".into(), 1, 80),
            ("B".into(), "N".into(), 1, 120),
            ("B".into(), "S".into(), 1, 50),
        ]
    );

    // ORDER BY over the 3-table join
    let o: Vec<(i64, String, String)> = c
        .query(
            "SELECT f.id, d1.name, d2.region \
             FROM fct f JOIN dm1 d1 ON f.d1 = d1.id JOIN dm2 d2 ON f.d2 = d2.id \
             ORDER BY f.amt DESC LIMIT 2",
        )
        .await
        .unwrap();
    assert_eq!(
        o,
        vec![(4, "B".into(), "N".into()), (1, "A".into(), "N".into())]
    );
}

/// Join + ORDER BY + LIMIT: the streaming hash-join feeds the spilling sorter,
/// so the result matches the materialising path (top-N by amount). [ESQL-6]
#[tokio::test]
async fn join_order_by_streaming() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE so_dim (id INT PRIMARY KEY, cat VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE so_facts (id INT PRIMARY KEY, dim_id INT, amt INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO so_dim VALUES (1,'A'),(2,'B'),(3,'C')")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO so_facts VALUES (1,1,50),(2,2,90),(3,3,10),(4,1,70),(5,2,90),(6,3,30)",
    )
    .await
    .unwrap();

    // top 3 by amt desc, id asc as tiebreak
    let rows: Vec<(i64, String, i64)> = c
        .query(
            "SELECT f.id, d.cat, f.amt FROM so_facts f JOIN so_dim d ON f.dim_id = d.id \
             ORDER BY f.amt DESC, f.id ASC LIMIT 3",
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (2, "B".into(), 90),
            (5, "B".into(), 90),
            (4, "A".into(), 70)
        ]
    );

    // LEFT join: an unmatched driving row appears with NULL partner, ordered
    let rows: Vec<(i64, Option<String>)> = c
        .query(
            "SELECT f.id, d.cat FROM so_facts f LEFT JOIN so_dim d ON f.dim_id = d.id \
             WHERE f.id IN (3, 6) ORDER BY f.id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(3, Some("C".into())), (6, Some("C".into()))]);

    // MySQL resolves an unqualified ORDER BY name against the projected output
    // before the joined input. The qualified wildcard exposes only the driving
    // table's `id`, so the partner's `id` does not make this ambiguous.
    let rows: Vec<(i64, i64, i64, String)> = c
        .query(
            "SELECT f.*, d.cat AS through_key
             FROM so_facts f JOIN so_dim d ON f.dim_id = d.id
             ORDER BY id DESC LIMIT 2",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(6, 3, 30, "C".into()), (5, 2, 90, "B".into())]);

    let error = c
        .query_drop(
            "SELECT * FROM so_facts f JOIN so_dim d ON f.dim_id = d.id
             ORDER BY id LIMIT 1",
        )
        .await
        .unwrap_err();
    // MySQL's 1052, which says where.
    assert!(
        error
            .to_string()
            .contains("Column 'id' in order clause is ambiguous"),
        "{error}"
    );
}

/// ESQL-50: the streaming join builds each combined row in a reusable buffer,
/// and for a *wide* partner whose columns the query mostly ignores it writes only
/// the read positions, leaving the rest at the NULL laid down once per driving
/// row. That makes two things silently breakable: a value from one partner row
/// surviving into the next combination, and a pair rejected by a residual `ON`
/// leaving its values behind. Both are asserted here on values.
///
/// The partner is deliberately 14 columns wide, because the selective copy is
/// only chosen when it beats copying the whole partner half.
#[tokio::test]
async fn wide_partner_rows_do_not_leak_between_combinations() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    let pad = (0..10)
        .map(|i| format!("p{i} VARCHAR(16)"))
        .collect::<Vec<_>>()
        .join(", ");
    c.query_drop(format!(
        "CREATE TABLE wl (k INT PRIMARY KEY, g INT, v INT, s VARCHAR(16), {pad})"
    ))
    .await
    .unwrap();
    c.query_drop(format!(
        "CREATE TABLE wr (k INT PRIMARY KEY, g INT, v INT, s VARCHAR(16), {pad})"
    ))
    .await
    .unwrap();
    // Two partner rows per key so a leak between combinations is observable, and
    // one row with a NULL key, which must match nothing.
    for i in 1..=6 {
        let p = (0..10)
            .map(|j| format!("'l{i}-{j}'"))
            .collect::<Vec<_>>()
            .join(",");
        c.query_drop(format!(
            "INSERT INTO wl VALUES ({i}, {}, {i}, 'l{i}', {p})",
            i % 3
        ))
        .await
        .unwrap();
        let p = (0..10)
            .map(|j| format!("'r{i}-{j}'"))
            .collect::<Vec<_>>()
            .join(",");
        c.query_drop(format!(
            "INSERT INTO wr VALUES ({i}, {}, {}, 'r{i}', {p})",
            i % 3,
            i * 10
        ))
        .await
        .unwrap();
    }
    c.query_drop(
        "INSERT INTO wr VALUES (99, NULL, 0, 'null-key', 'x','x','x','x','x','x','x','x','x','x')",
    )
    .await
    .unwrap();

    // 6 left rows x 2 partners per g-group (g = 1,2,0 -> two rows each).
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM wl JOIN wr ON wl.g = wr.g")
        .await
        .unwrap();
    assert_eq!(got, Some(12), "NULL-keyed partner row must match nothing");

    // Exactly one partner column is read, so this takes the selective copy. Each
    // combination must see *its own* partner value.
    let rows: Vec<(i64, i64)> = c
        .query("SELECT wl.k, wr.v FROM wl JOIN wr ON wl.g = wr.g ORDER BY wl.k, wr.v")
        .await
        .unwrap();
    let mut expect: Vec<(i64, i64)> = Vec::new();
    for l in 1..=6i64 {
        for r in 1..=6i64 {
            if l % 3 == r % 3 {
                expect.push((l, r * 10));
            }
        }
    }
    expect.sort();
    assert_eq!(rows, expect, "partner value leaked across combinations");

    // A residual ON rejects some pairs; a LEFT join must then NULL-extend rather
    // than show the rejected pair's values.
    let rows: Vec<(i64, Option<i64>)> = c
        .query(
            "SELECT wl.k, wr.v FROM wl LEFT JOIN wr ON wl.g = wr.g AND wr.v > 40 \
             ORDER BY wl.k, wr.v",
        )
        .await
        .unwrap();
    let mut expect: Vec<(i64, Option<i64>)> = Vec::new();
    for l in 1..=6i64 {
        let ms: Vec<i64> = (1..=6i64)
            .filter(|r| l % 3 == r % 3 && r * 10 > 40)
            .map(|r| r * 10)
            .collect();
        if ms.is_empty() {
            expect.push((l, None));
        } else {
            for m in ms {
                expect.push((l, Some(m)));
            }
        }
    }
    expect.sort();
    assert_eq!(rows, expect, "rejected pair leaked into the NULL-extension");

    // Reading many partner columns takes the whole-half copy instead: same answer.
    let rows: Vec<(i64, i64, String, String)> = c
        .query("SELECT wl.k, wr.v, wr.s, wr.p9 FROM wl JOIN wr ON wl.k = wr.k ORDER BY wl.k")
        .await
        .unwrap();
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[2], (3, 30, "r3".into(), "r3-9".into()));
}

/// Late materialisation (ESQL-49), single table: `ORDER BY ... LIMIT` decodes
/// only the filter and sort-key columns until a row wins the top-N admission
/// test. Rows must still come back complete and in the right order, and the
/// filter must see columns nothing else references.
#[tokio::test]
async fn ordered_limit_late_materialisation_returns_complete_rows() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE lm_t (k INT PRIMARY KEY, n INT, s VARCHAR(16), pad VARCHAR(16))")
        .await
        .unwrap();
    let vals = (1..=200)
        .map(|i| format!("({i},{},'s{}','pad{i}')", (i * 37) % 200, i % 7))
        .collect::<Vec<_>>()
        .join(",");
    c.query_drop(format!("INSERT INTO lm_t VALUES {vals}"))
        .await
        .unwrap();

    // ORDER BY and WHERE on columns outside the projection; the payload column
    // is only ever read for the rows that survive.
    let rows: Vec<(i64, String)> = c
        .query("SELECT k, pad FROM lm_t WHERE s = 's3' ORDER BY n LIMIT 3")
        .await
        .unwrap();
    let expect: Vec<(i64, String)> = {
        let mut v: Vec<(i64, i64)> = (1..=200i64)
            .filter(|i| i % 7 == 3)
            .map(|i| (i, (i * 37) % 200))
            .collect();
        v.sort_by_key(|&(k, n)| (n, k));
        v.into_iter()
            .take(3)
            .map(|(k, _)| (k, format!("pad{k}")))
            .collect()
    };
    assert_eq!(rows, expect);

    // OFFSET must still be honoured by the heap, and DESC too.
    let rows: Vec<(i64,)> = c
        .query("SELECT k FROM lm_t ORDER BY n DESC LIMIT 2 OFFSET 1")
        .await
        .unwrap();
    let mut all: Vec<(i64, i64)> = (1..=200i64).map(|i| (i, (i * 37) % 200)).collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    assert_eq!(rows, vec![(all[1].0,), (all[2].0,)]);
}

/// Late materialisation (ESQL-49): the streaming join paths decode only the
/// columns a query reads. Every column that is read but *not* projected -- the
/// join key, a WHERE column, an ORDER BY key, an aggregate argument -- must
/// still be materialised, and columns of the same bare name on both sides must
/// not be confused. Getting that wrong yields NULLs or wrong values silently
/// rather than an error, so it is asserted here on values, not just row counts.
#[tokio::test]
async fn join_late_materialisation_reads_unprojected_columns() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // Deliberately identical column names on both sides (`g`, `s`): a mask built
    // by bare-name matching would map `r.g` onto `l.g`.
    c.query_drop("CREATE TABLE lm_l (k INT PRIMARY KEY, g INT, s VARCHAR(16), pad VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE lm_r (k INT PRIMARY KEY, g INT, s VARCHAR(16), pad VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO lm_l VALUES (1,10,'a','pl1'),(2,20,'b','pl2'),(3,30,'c','pl3')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO lm_r VALUES (1,11,'x','pr1'),(2,22,'y','pr2'),(3,33,'z','pr3')")
        .await
        .unwrap();

    // COUNT(*) reads no column of either side -- but the join key still must be.
    let n: Vec<i64> = c
        .query("SELECT COUNT(*) FROM lm_l JOIN lm_r ON lm_l.k = lm_r.k")
        .await
        .unwrap();
    assert_eq!(n, vec![3]);

    // Aggregate argument and WHERE column, neither of them projected.
    let n: Vec<i64> = c
        .query("SELECT SUM(lm_r.g) FROM lm_l JOIN lm_r ON lm_l.k = lm_r.k WHERE lm_l.g > 10")
        .await
        .unwrap();
    assert_eq!(n, vec![55], "same-named columns on both sides confused");

    // GROUP BY on the partner's `s`, projecting only the aggregate.
    let mut rows: Vec<(String, i64)> = c
        .query("SELECT lm_r.s, COUNT(*) FROM lm_l JOIN lm_r ON lm_l.k = lm_r.k GROUP BY lm_r.s")
        .await
        .unwrap();
    rows.sort();
    assert_eq!(
        rows,
        vec![("x".into(), 1), ("y".into(), 1), ("z".into(), 1)]
    );

    // ORDER BY a column that is neither projected nor filtered: with LIMIT this
    // is the top-N admission path, which must not drop or reorder rows.
    let rows: Vec<(i64, String)> = c
        .query(
            "SELECT lm_l.k, lm_l.s FROM lm_l JOIN lm_r ON lm_l.k = lm_r.k \
             ORDER BY lm_r.g DESC LIMIT 2",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(3, "c".into()), (2, "b".into())]);

    // `SELECT *` reads every column, including the ones nothing else touches.
    type WideRow = (i64, i64, String, String, i64, i64, String, String);
    let rows: Vec<WideRow> = c
        .query("SELECT * FROM lm_l JOIN lm_r ON lm_l.k = lm_r.k ORDER BY lm_l.k LIMIT 1")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![(
            1,
            10,
            "a".into(),
            "pl1".into(),
            1,
            11,
            "x".into(),
            "pr1".into()
        )]
    );
}

/// Join + GROUP BY where the partner is NOT indexed on the join key, so the
/// streaming path declines and the materialising `join_select` handles the
/// aggregation. Same correct result -- this guards the fallback path.
#[tokio::test]
async fn join_group_by_fallback() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE authors (id INT PRIMARY KEY, name VARCHAR(32))")
        .await
        .unwrap();
    // author_id is a plain column (no index) -> streaming NLJ does not apply
    c.query_drop("CREATE TABLE books (id INT PRIMARY KEY, author_id INT, price INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO authors VALUES (1,'Tolkien'),(2,'Le Guin')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO books VALUES (1,1,30),(2,1,20),(3,2,25)")
        .await
        .unwrap();

    let mut rows: Vec<(String, i64, i64)> = c
        .query(
            "SELECT a.name, COUNT(*), SUM(b.price) \
             FROM authors a JOIN books b ON b.author_id = a.id \
             GROUP BY a.name",
        )
        .await
        .unwrap();
    rows.sort();
    assert_eq!(
        rows,
        vec![("Le Guin".into(), 1, 25), ("Tolkien".into(), 2, 50)]
    );
}

/// LEFT join + GROUP BY: an unmatched driving row must form a NULL-category
/// group, matching MySQL semantics.
#[tokio::test]
async fn left_join_group_by_streaming() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE dim (id INT PRIMARY KEY, category VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE facts (id INT PRIMARY KEY, dim_id INT, amount INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dim VALUES (1,'A'),(2,'B'),(3,'A')")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO facts VALUES (1,1,10),(2,1,20),(3,2,5),(4,3,7),(5,2,15),(6,1,3),(7,99,100)",
    )
    .await
    .unwrap();

    // fact 7 has dim_id=99 (no match) -> NULL category group of count 1
    let mut rows: Vec<(Option<String>, i64)> = c
        .query(
            "SELECT d.category, COUNT(*) \
             FROM facts f LEFT JOIN dim d ON f.dim_id = d.id \
             GROUP BY d.category",
        )
        .await
        .unwrap();
    rows.sort();
    assert_eq!(
        rows,
        vec![(None, 1), (Some("A".into()), 4), (Some("B".into()), 2)]
    );
}

/// MySQL's `INSERT ... SET col = val` shorthand (rewritten to the standard form).
/// BIGINT UNSIGNED: values above i64::MAX and unsigned bitwise results round-trip
/// and display correctly (Value::UInt). [ESQL-10]
#[tokio::test]
async fn bigint_unsigned() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // bitwise results are BIGINT UNSIGNED (64-bit), not signed
    let v: u64 = c
        .query_first("SELECT 18446744073709551615 & 18446744073709551615")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v, u64::MAX);
    let v: u64 = c.query_first("SELECT 1 << 63").await.unwrap().unwrap();
    assert_eq!(v, 1u64 << 63);

    // native (binary) protocol path
    let v: u64 = c
        .exec_first("SELECT ? << ?", (1u64, 63u64))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v, 1u64 << 63);

    // BIGINT UNSIGNED column stores and reads values above i64::MAX exactly
    c.query_drop("CREATE TABLE u (id INT PRIMARY KEY, big BIGINT UNSIGNED)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO u VALUES (1, 18446744073709551610), (2, 42)")
        .await
        .unwrap();
    let rows: Vec<(i64, u64)> = c.query("SELECT id, big FROM u ORDER BY id").await.unwrap();
    assert_eq!(rows, vec![(1, 18446744073709551610), (2, 42)]);
}

/// Unary bitwise-NOT `~` (rewritten to XOR with all-ones), returning BIGINT
/// UNSIGNED, including unsigned arithmetic on the result. [ESQL-3 / ESQL-10]
#[tokio::test]
async fn bitwise_not() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let v: u64 = c.query_first("SELECT ~5").await.unwrap().unwrap();
    assert_eq!(v, u64::MAX - 5);
    let v: u64 = c.query_first("SELECT ~0").await.unwrap().unwrap();
    assert_eq!(v, u64::MAX);
    let v: u64 = c.query_first("SELECT ~~5").await.unwrap().unwrap();
    assert_eq!(v, 5); // double NOT
    let v: u64 = c.query_first("SELECT ~(1 + 1)").await.unwrap().unwrap();
    assert_eq!(v, u64::MAX - 2);
    // unsigned arithmetic on the NOT result
    let v: u64 = c.query_first("SELECT ~1 + 1").await.unwrap().unwrap();
    assert_eq!(v, u64::MAX);

    c.query_drop("CREATE TABLE bn (id INT PRIMARY KEY, flags INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO bn VALUES (1, 5)").await.unwrap();
    let v: u64 = c
        .query_first("SELECT ~flags FROM bn")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v, u64::MAX - 5);
}

/// Bitwise shift operators `<<` and `>>` (parsed via the generic-dialect
/// fallback, evaluated as 64-bit shifts). [ESQL-3]
#[tokio::test]
async fn bitwise_shift_operators() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let v: i64 = c.query_first("SELECT 8 << 2").await.unwrap().unwrap();
    assert_eq!(v, 32);
    let v: i64 = c.query_first("SELECT 255 >> 4").await.unwrap().unwrap();
    assert_eq!(v, 15);

    c.query_drop("CREATE TABLE bw (id INT PRIMARY KEY, flags INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO bw VALUES (1,5),(2,8)")
        .await
        .unwrap();
    let rows: Vec<(i64, i64, i64)> = c
        .query("SELECT id, flags << 1, flags >> 1 FROM bw ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 10, 2), (2, 16, 4)]);
}

/// GROUP BY ... WITH ROLLUP adds per-prefix subtotal rows and a grand total,
/// re-aggregating base rows at each level (so AVG stays correct). [ESQL-3]
#[tokio::test]
async fn group_by_with_rollup() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE sales (region VARCHAR(8), product VARCHAR(8), amt INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO sales VALUES ('N','A',10),('N','B',20),('S','A',5),('S','A',15)")
        .await
        .unwrap();

    // two-column rollup: details + per-region subtotals (product NULL) + grand
    // total (both NULL). ORDER BY sorts NULLs first.
    let rows: Vec<(Option<String>, Option<String>, i64)> = c
        .query(
            "SELECT region, product, SUM(amt) FROM sales \
             GROUP BY region, product WITH ROLLUP ORDER BY region, product",
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (None, None, 50), // grand total
            (Some("N".into()), None, 30),
            (Some("N".into()), Some("A".into()), 10),
            (Some("N".into()), Some("B".into()), 20),
            (Some("S".into()), None, 20),
            (Some("S".into()), Some("A".into()), 20),
        ]
    );
}

/// WITH ROLLUP re-aggregates base rows per level, so AVG is the true overall
/// average, not an average of group averages. [ESQL-3]
#[tokio::test]
async fn rollup_avg_is_reaggregated() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE t (g VARCHAR(4), v INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t VALUES ('a',10),('a',20),('a',30),('b',100)")
        .await
        .unwrap();
    let rows: Vec<(Option<String>, f64, i64)> = c
        .query("SELECT g, AVG(v), COUNT(*) FROM t GROUP BY g WITH ROLLUP ORDER BY g")
        .await
        .unwrap();
    // grand AVG = (10+20+30+100)/4 = 40, not (20+100)/2 = 60
    assert_eq!(rows[0], (None, 40.0, 4));
    assert_eq!(rows[1], (Some("a".into()), 20.0, 3));
    assert_eq!(rows[2], (Some("b".into()), 100.0, 1));
}

/// MySQL's comma-style multi-table UPDATE (rewritten to CROSS JOIN + WHERE).
#[tokio::test]
async fn comma_multi_table_update() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE a (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE b (id INT PRIMARY KEY, w INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO a VALUES (1,0),(2,0)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO b VALUES (1,10),(2,20)")
        .await
        .unwrap();

    c.query_drop("UPDATE a, b SET a.v = b.w WHERE a.id = b.id")
        .await
        .unwrap();

    let rows: Vec<(i64, i64)> = c.query("SELECT id, v FROM a ORDER BY id").await.unwrap();
    assert_eq!(rows, vec![(1, 10), (2, 20)]);
}

/// MySQL's `INSERT ... SET col = val` shorthand (rewritten to the standard form).
#[tokio::test]
async fn insert_set_shorthand() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR(32), qty INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t SET id = 1, name = 'a,b', qty = 5")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t SET id = 2, name = 'x', qty = 9")
        .await
        .unwrap();
    // ON DUPLICATE KEY UPDATE preserved
    c.query_drop(
        "INSERT INTO t SET id = 1, name = 'z', qty = 1 ON DUPLICATE KEY UPDATE qty = qty + 100",
    )
    .await
    .unwrap();

    let rows: Vec<(i64, String, i64)> = c
        .query("SELECT id, name, qty FROM t ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, "a,b".into(), 105), (2, "x".into(), 9)]);
}

#[tokio::test]
async fn scalar_subqueries_in_insert_value_rows() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE properties (id INT PRIMARY KEY, `key` VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE entity_values (id INT PRIMARY KEY, property_id INT, value VARCHAR(16))",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO properties VALUES (10, 'first'), (20, 'second')")
        .await
        .unwrap();

    c.query_drop(
        "INSERT INTO entity_values (id, property_id, value) VALUES
         (1, (SELECT id FROM properties WHERE `key` = 'first'), 'a'),
         (2, (SELECT id FROM properties WHERE `key` = 'second'), 'b')
         ON DUPLICATE KEY UPDATE value = VALUES(value)",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO entity_values (id, property_id, value) VALUES
         (1, (SELECT id FROM properties WHERE `key` = 'first'), 'updated')
         ON DUPLICATE KEY UPDATE value = VALUES(value)",
    )
    .await
    .unwrap();

    let rows: Vec<(i64, i64, String)> = c
        .query("SELECT id, property_id, value FROM entity_values ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 10, "updated".into()), (2, 20, "b".into())]);
}

#[tokio::test]
async fn duplicate_key_update_honors_unique_secondary_indexes() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE keyed_values (
            id BIGINT AUTO_INCREMENT PRIMARY KEY,
            `key` VARCHAR(16) UNIQUE,
            label VARCHAR(16)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO keyed_values (`key`, label) VALUES ('a', 'old-a'), ('b', 'old-b')")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO keyed_values (`key`, label) VALUES ('a', 'new-a'), ('b', 'new-b')
         ON DUPLICATE KEY UPDATE label = VALUES(label)",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO keyed_values (`key`, label) VALUES ('c', 'first'), ('c', 'second')
         ON DUPLICATE KEY UPDATE label = VALUES(label)",
    )
    .await
    .unwrap();

    let rows: Vec<(i64, String, String)> = c
        .query("SELECT id, `key`, label FROM keyed_values ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, "a".into(), "new-a".into()),
            (2, "b".into(), "new-b".into()),
            (5, "c".into(), "second".into()),
        ]
    );

    c.query_drop("CREATE TABLE unique_only (`key` VARCHAR(16) UNIQUE, label VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO unique_only VALUES ('a', 'old')")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO unique_only VALUES ('a', 'new')
         ON DUPLICATE KEY UPDATE label = VALUES(label)",
    )
    .await
    .unwrap();
    let rows: Vec<(String, String)> = c.query("SELECT * FROM unique_only").await.unwrap();
    assert_eq!(rows, vec![("a".into(), "new".into())]);

    c.query_drop("INSERT INTO keyed_values (`key`, label) VALUES ('d', 'old-d')")
        .await
        .unwrap();
    // Colliding with two rows, on the primary key and on a unique key, the
    // primary key's row is updated, as in MySQL. This was an error of
    // Elyra's own ("more than one unique row").
    c.query_drop(
        "INSERT INTO keyed_values (id, `key`, label) VALUES (1, 'd', 'conflict')
         ON DUPLICATE KEY UPDATE label = VALUES(label)",
    )
    .await
    .unwrap();
    let rows: Vec<(i64, String, String)> = c
        .query("SELECT id, `key`, label FROM keyed_values ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, "a".into(), "conflict".into()),
            (2, "b".into(), "new-b".into()),
            (5, "c".into(), "second".into()),
            (7, "d".into(), "old-d".into()),
        ]
    );
}

/// SELECT DISTINCT deduplicates (was previously a no-op), applies LIMIT after
/// dedup, and is collation-aware. [ESQL-8 / ESQL-4]
#[tokio::test]
async fn select_distinct() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE u (id INT PRIMARY KEY, name VARCHAR(16), g VARCHAR(8) COLLATE utf8mb4_bin)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO u VALUES (1,'a','X'),(2,'a','X'),(3,'b','x'),(4,'a','x')")
        .await
        .unwrap();

    // basic dedup
    let names: Vec<String> = c
        .query("SELECT DISTINCT name FROM u ORDER BY name")
        .await
        .unwrap();
    assert_eq!(names, vec!["a", "b"]);

    // multi-column dedup
    let pairs: Vec<(String, String)> = c
        .query("SELECT DISTINCT name, g FROM u ORDER BY name, g")
        .await
        .unwrap();
    // (a,X),(a,X),(b,x),(a,x) -> three distinct pairs (g is _bin, so X != x)
    assert_eq!(
        pairs,
        vec![
            ("a".into(), "X".into()),
            ("a".into(), "x".into()),
            ("b".into(), "x".into())
        ]
    );

    // LIMIT applies AFTER distinct
    let limited: Vec<String> = c
        .query("SELECT DISTINCT name FROM u ORDER BY name LIMIT 1")
        .await
        .unwrap();
    assert_eq!(limited, vec!["a"]);

    // _bin column: 'X' and 'x' are distinct
    let gs: Vec<String> = c
        .query("SELECT DISTINCT g FROM u ORDER BY g")
        .await
        .unwrap();
    assert_eq!(gs, vec!["X", "x"]);
}

/// Default (case-insensitive) DISTINCT folds case, so 'A' and 'a' collapse.
#[tokio::test]
async fn select_distinct_case_insensitive() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE v (id INT PRIMARY KEY, name VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO v VALUES (1,'A'),(2,'a'),(3,'b')")
        .await
        .unwrap();
    let names: Vec<String> = c
        .query("SELECT DISTINCT name FROM v ORDER BY name")
        .await
        .unwrap();
    assert_eq!(names.len(), 2); // A/a fold to one group
}

/// A `_bin` column sorts and groups case-sensitively (byte order); the default
/// column is case-insensitive. [ESQL-4]
#[tokio::test]
async fn binary_collation_order_and_group() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR(16) COLLATE utf8mb4_bin)")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO t VALUES (1,'Apple'),(2,'apple'),(3,'Banana'),(4,'apple'),(5,'BANANA')",
    )
    .await
    .unwrap();

    // ORDER BY on a _bin column uses byte order: uppercase (0x41..) before
    // lowercase (0x61..), so all-caps 'BANANA' sorts before 'Banana'.
    let ordered: Vec<String> = c.query("SELECT name FROM t ORDER BY name").await.unwrap();
    assert_eq!(ordered, vec!["Apple", "BANANA", "Banana", "apple", "apple"]);

    // GROUP BY on a _bin column keeps distinct case as distinct groups.
    let mut groups: Vec<(String, i64)> = c
        .query("SELECT name, COUNT(*) FROM t GROUP BY name")
        .await
        .unwrap();
    groups.sort();
    assert_eq!(
        groups,
        vec![
            ("Apple".into(), 1),
            ("BANANA".into(), 1),
            ("Banana".into(), 1),
            ("apple".into(), 2),
        ]
    );
}

/// An equi-join on a `_bin` column matches by exact bytes (case-sensitive);
/// the default column matches case-insensitively. [ESQL-4]
#[tokio::test]
async fn binary_collation_join_key() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE a (id INT PRIMARY KEY, code VARCHAR(8) COLLATE utf8mb4_bin)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE b (id INT PRIMARY KEY, code VARCHAR(8) COLLATE utf8mb4_bin, label VARCHAR(16))",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO a VALUES (1,'X'),(2,'x')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO b VALUES (1,'X','upper'),(2,'x','lower')")
        .await
        .unwrap();

    let rows: Vec<(i64, String)> = c
        .query("SELECT a.id, b.label FROM a JOIN b ON a.code = b.code ORDER BY a.id")
        .await
        .unwrap();
    // X matches X, x matches x -- not the cross product
    assert_eq!(rows, vec![(1, "upper".into()), (2, "lower".into())]);
}

/// The default (case-insensitive) column still groups case-insensitively, so the
/// _bin behavior above is genuinely opt-in.
#[tokio::test]
async fn default_collation_group_is_case_insensitive() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t VALUES (1,'Apple'),(2,'apple'),(3,'APPLE')")
        .await
        .unwrap();

    let groups: Vec<(String, i64)> = c
        .query("SELECT name, COUNT(*) FROM t GROUP BY name")
        .await
        .unwrap();
    // one case-insensitive group of 3
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].1, 3);
}

/// ENUM columns are constrained to their declared members (via a synthesized
/// CHECK). [ESQL-2]
#[tokio::test]
async fn enum_value_validation() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, status ENUM('active','inactive','pending'))")
        .await
        .unwrap();

    c.query_drop("INSERT INTO t VALUES (1,'active')")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t VALUES (2, NULL)")
        .await
        .unwrap(); // nullable enum

    // a value outside the member list is rejected
    let bad = c.query_drop("INSERT INTO t VALUES (3,'bogus')").await;
    assert!(bad.is_err(), "ENUM must reject a non-member value");

    let rows: Vec<(i64, Option<String>)> = c
        .query("SELECT id, status FROM t ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, Some("active".into())), (2, None)]);
}

/// SET columns accept a comma-separated subset of their members (and empty/NULL),
/// and reject any value containing a non-member. [ESQL-2]
#[tokio::test]
async fn set_value_validation() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, perms SET('read','write','admin'))")
        .await
        .unwrap();

    for (id, v) in [(1, "read"), (2, "read,write"), (3, "")] {
        c.query_drop(format!("INSERT INTO t VALUES ({id},'{v}')"))
            .await
            .unwrap();
    }
    c.query_drop("INSERT INTO t VALUES (4, NULL)")
        .await
        .unwrap();

    // a non-member (alone or within a subset) is rejected
    assert!(c
        .query_drop("INSERT INTO t VALUES (5,'delete')")
        .await
        .is_err());
    assert!(c
        .query_drop("INSERT INTO t VALUES (6,'read,bogus')")
        .await
        .is_err());

    let n: i64 = c
        .query_first("SELECT COUNT(*) FROM t")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 4);
}

#[tokio::test]
async fn data_types() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE dt (id INT PRIMARY KEY, price DECIMAL(10,2), d DATE, doc JSON, big BIGINT)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO dt VALUES (1, 19.95, '2026-07-13', '{\"a\": 1}', 9000000000)")
        .await
        .unwrap();

    // DECIMAL and DATE read back as strings (no chrono/bigdecimal features).
    let (price, d, big): (String, String, i64) = c
        .query_first("SELECT price, d, big FROM dt WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(price, "19.95");
    assert_eq!(d, "2026-07-13");
    assert_eq!(big, 9_000_000_000);

    let doc: String = c
        .query_first("SELECT doc FROM dt WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert!(doc.contains("\"a\""), "json was {doc}");
}

// MySQL accepts datetime-shaped bound strings for DATE columns and stores only
// the date component, including both midnight and non-midnight values.
#[tokio::test]
async fn date_columns_accept_datetime_shaped_prepared_values() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE bound_dates (id INT PRIMARY KEY, d DATE NOT NULL)")
        .await
        .unwrap();
    c.exec_drop(
        "INSERT INTO bound_dates VALUES (?, ?), (?, ?)",
        (1, "2026-08-02 00:00:00", 2, "2026-08-03 23:59:59"),
    )
    .await
    .unwrap();

    let rows: Vec<(i64, String)> = c
        .query("SELECT id, d FROM bound_dates ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![(1, "2026-08-02".into()), (2, "2026-08-03".into())]
    );
    assert!(c
        .exec_drop(
            "INSERT INTO bound_dates VALUES (?, ?)",
            (3, "2026-02-30 00:00:00"),
        )
        .await
        .is_err());
}

#[tokio::test]
async fn introspection() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE widgets (id INT PRIMARY KEY, label VARCHAR(32))")
        .await
        .unwrap();

    let tables: Vec<String> = c.query("SHOW TABLES").await.unwrap();
    assert!(tables.iter().any(|t| t == "widgets"), "tables: {tables:?}");

    let n: i64 = c
        .query_first("SELECT COUNT(*) FROM information_schema.columns WHERE table_name = 'widgets'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 2);
}

// Keep the standard table-introspection columns present and binary-protocol
// compatible even when only best-effort size metadata is available.
#[tokio::test]
async fn table_introspection_columns_are_available() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE introspected_table (id INT PRIMARY KEY)")
        .await
        .unwrap();

    let rows: Vec<(String, String, i64, String, String, String)> = c
        .exec(
            "SELECT table_name AS `name`, table_schema AS `schema`, \
                    (data_length + index_length) AS `size`, \
                    table_comment AS `comment`, engine AS `engine`, \
                    table_collation AS `collation` \
             FROM information_schema.tables \
             WHERE table_type IN ('BASE TABLE', 'SYSTEM VERSIONED') \
               AND table_schema IN ('elyra') \
             ORDER BY table_schema, table_name",
            (),
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![(
            "introspected_table".into(),
            "elyra".into(),
            0,
            String::new(),
            "ElyraSQL".into(),
            "utf8mb4_0900_ai_ci".into(),
        )]
    );

    let rows: Vec<(String, String, Option<i64>, String, String, String)> = c
        .exec(
            "SELECT t.TABLE_NAME, t.ENGINE, t.AUTO_INCREMENT,
                    t.TABLE_COMMENT, t.CREATE_OPTIONS, ccsa.CHARACTER_SET_NAME
             FROM information_schema.TABLES t
             INNER JOIN information_schema.COLLATION_CHARACTER_SET_APPLICABILITY ccsa
                ON ccsa.COLLATION_NAME = t.TABLE_COLLATION
             WHERE t.TABLE_SCHEMA = 'elyra'
               AND t.TABLE_NAME = 'introspected_table'
               AND t.TABLE_TYPE = 'BASE TABLE'",
            (),
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![(
            "introspected_table".into(),
            "ElyraSQL".into(),
            None,
            String::new(),
            String::new(),
            "utf8mb4".into(),
        )]
    );
}

#[tokio::test]
async fn catalog_qualified_wildcards_validate_complete_relation_paths() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE wildcard_catalog_target (id INT PRIMARY KEY)")
        .await
        .unwrap();

    for sql in [
        "SELECT catalog_table.*
         FROM information_schema.TABLES AS catalog_table
         WHERE catalog_table.TABLE_NAME = 'wildcard_catalog_target'",
        "SELECT information_schema.catalog_table.*
         FROM information_schema.TABLES AS catalog_table
         WHERE catalog_table.TABLE_NAME = 'wildcard_catalog_target'",
        "SELECT information_schema.TABLES.*
         FROM information_schema.TABLES
         WHERE information_schema.TABLES.TABLE_NAME = 'wildcard_catalog_target'",
        "SELECT catalog_table.*, COUNT(*) AS matching_rows
         FROM information_schema.TABLES AS catalog_table
         WHERE catalog_table.TABLE_NAME = 'wildcard_catalog_target'
         GROUP BY catalog_table.TABLE_NAME",
        "SELECT mysql.user.*
         FROM mysql.user
         WHERE mysql.user.User = 'root'",
        "SELECT mysql.catalog_user.*
         FROM mysql.user AS catalog_user
         WHERE catalog_user.User = 'root'",
        "SELECT catalog_user.*, COUNT(*) AS matching_rows
         FROM mysql.user AS catalog_user
         WHERE catalog_user.User = 'root'
         GROUP BY catalog_user.User",
        "SELECT information_schema.TABLES.*, mysql.user.*
         FROM information_schema.TABLES
         JOIN mysql.user ON mysql.user.User = 'root'
         WHERE information_schema.TABLES.TABLE_NAME = 'wildcard_catalog_target'",
        "SELECT catalog_table.*, catalog_user.*
         FROM information_schema.TABLES AS catalog_table
         JOIN mysql.user AS catalog_user ON catalog_user.User = 'root'
         WHERE catalog_table.TABLE_NAME = 'wildcard_catalog_target'",
    ] {
        let rows: Vec<mysql_async::Row> = c.query(sql).await.unwrap();
        assert_eq!(rows.len(), 1, "{sql}");
        if sql.contains("TABLES") {
            assert_eq!(
                rows[0].get::<String, _>("TABLE_NAME").as_deref(),
                Some("wildcard_catalog_target"),
                "{sql}"
            );
        }
        if sql.contains("user") {
            assert_eq!(
                rows[0].get::<String, _>("User").as_deref(),
                Some("root"),
                "{sql}"
            );
        }
        assert!(
            rows[0]
                .columns_ref()
                .iter()
                .all(|column| !column.name_str().contains('.')),
            "wildcard output names must remain unqualified: {sql}"
        );
        if sql.contains("matching_rows") {
            assert_eq!(rows[0].get::<i64, _>("matching_rows"), Some(1), "{sql}");
        }
    }

    for sql in [
        // Plain virtual-relation projection: a multi-part wildcard must name the
        // exact unaliased relation, or schema plus alias for a two-part source.
        "SELECT missing_alias.* FROM information_schema.TABLES AS catalog_table LIMIT 1",
        "SELECT mysql.TABLES.* FROM information_schema.TABLES LIMIT 1",
        "SELECT def.information_schema.TABLES.* FROM information_schema.TABLES LIMIT 1",
        "SELECT mysql.catalog_table.* FROM information_schema.TABLES AS catalog_table LIMIT 1",
        "SELECT def.information_schema.catalog_table.*
         FROM information_schema.TABLES AS catalog_table LIMIT 1",
        "SELECT information_schema.TABLES.*
         FROM information_schema.TABLES AS catalog_table LIMIT 1",
        "SELECT information_schema.user.* FROM mysql.user LIMIT 1",
        "SELECT def.mysql.user.* FROM mysql.user LIMIT 1",
        "SELECT information_schema.catalog_user.*
         FROM mysql.user AS catalog_user LIMIT 1",
        "SELECT def.mysql.catalog_user.* FROM mysql.user AS catalog_user LIMIT 1",
        "SELECT mysql.user.* FROM mysql.user AS catalog_user LIMIT 1",
        // Aggregate projection has its own wildcard expansion plan.
        "SELECT mysql.TABLES.*, COUNT(*)
         FROM information_schema.TABLES GROUP BY TABLE_NAME LIMIT 1",
        "SELECT information_schema.user.*, COUNT(*)
         FROM mysql.user GROUP BY User LIMIT 1",
        // Joined relations are qualified after materialisation and must not let
        // an unrelated schema prefix select a relation by its final name.
        "SELECT mysql.TABLES.*
         FROM information_schema.TABLES
         JOIN mysql.user ON mysql.user.User = 'root' LIMIT 1",
        "SELECT def.mysql.user.*
         FROM information_schema.TABLES
         JOIN mysql.user ON mysql.user.User = 'root' LIMIT 1",
        "SELECT mysql.catalog_table.*
         FROM information_schema.TABLES AS catalog_table
         JOIN mysql.user AS catalog_user ON catalog_user.User = 'root' LIMIT 1",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "expected invalid wildcard relation for {sql}, got {error:?}"
        );
    }
}

#[tokio::test]
async fn malformed_virtual_source_paths_are_rejected_everywhere() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    for sql in [
        // Plain projection, unaliased and aliased, for both virtual schemas.
        "SELECT def.information_schema.TABLES.*
         FROM def.information_schema.TABLES LIMIT 1",
        "SELECT t.* FROM def.information_schema.TABLES AS t LIMIT 1",
        "SELECT def.mysql.user.* FROM def.mysql.user LIMIT 1",
        "SELECT u.* FROM def.mysql.user AS u LIMIT 1",
        // Aggregate wildcard planning is a separate engine path.
        "SELECT def.information_schema.TABLES.*, COUNT(*)
         FROM def.information_schema.TABLES GROUP BY TABLE_NAME LIMIT 1",
        "SELECT t.*, COUNT(*)
         FROM def.information_schema.TABLES AS t GROUP BY TABLE_NAME LIMIT 1",
        "SELECT def.mysql.user.*, COUNT(*)
         FROM def.mysql.user GROUP BY User LIMIT 1",
        "SELECT u.*, COUNT(*) FROM def.mysql.user AS u GROUP BY User LIMIT 1",
        // Materialised joins must reject the malformed source before loading it.
        "SELECT def.information_schema.TABLES.*
         FROM def.information_schema.TABLES
         JOIN mysql.user AS u ON u.User = 'root' LIMIT 1",
        "SELECT t.* FROM def.information_schema.TABLES AS t
         JOIN mysql.user AS u ON u.User = 'root' LIMIT 1",
        "SELECT def.mysql.user.* FROM information_schema.TABLES AS t
         JOIN def.mysql.user ON User = 'root' LIMIT 1",
        "SELECT u.* FROM information_schema.TABLES AS t
         JOIN def.mysql.user AS u ON u.User = 'root' LIMIT 1",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "expected malformed virtual source error for {sql}, got {error:?}"
        );
    }

    for (sql, params) in [
        (
            "SELECT def.information_schema.TABLES.*
             FROM def.information_schema.TABLES WHERE TABLE_NAME = ?",
            ("missing",),
        ),
        (
            "SELECT t.* FROM def.information_schema.TABLES AS t WHERE TABLE_NAME = ?",
            ("missing",),
        ),
        (
            "SELECT def.mysql.user.* FROM def.mysql.user WHERE User = ?",
            ("root",),
        ),
        (
            "SELECT u.* FROM def.mysql.user AS u WHERE User = ?",
            ("root",),
        ),
    ] {
        let error = c.exec_drop(sql, params).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "native prepared execution accepted malformed source {sql}: {error:?}"
        );
    }
}

#[tokio::test]
async fn schema_qualified_alias_wildcards_follow_mysql_identity() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE wildcard_alias_source (
            id INT PRIMARY KEY,
            label VARCHAR(16)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO wildcard_alias_source VALUES (1, 'stored')")
        .await
        .unwrap();

    for (sql, expected_names) in [
        (
            "SELECT information_schema.t.*
             FROM information_schema.TABLES AS t
             WHERE t.TABLE_NAME = 'wildcard_alias_source'",
            vec![
                "TABLE_SCHEMA",
                "TABLE_NAME",
                "TABLE_TYPE",
                "ENGINE",
                "TABLE_ROWS",
                "DATA_LENGTH",
                "INDEX_LENGTH",
                "TABLE_COMMENT",
                "TABLE_COLLATION",
                "AUTO_INCREMENT",
                "CREATE_OPTIONS",
            ],
        ),
        (
            "SELECT mysql.u.* FROM mysql.user AS u WHERE u.User = 'root'",
            vec![
                "Host",
                "User",
                "Select_priv",
                "Insert_priv",
                "Update_priv",
                "Delete_priv",
                "Create_priv",
                "Drop_priv",
                "Super_priv",
                "plugin",
                "authentication_string",
                "account_locked",
                "password_expired",
            ],
        ),
        (
            "SELECT elyra.o.* FROM elyra.wildcard_alias_source AS o",
            vec!["id", "label"],
        ),
        (
            "SELECT elyra.wildcard_alias_source.* FROM wildcard_alias_source",
            vec!["id", "label"],
        ),
        (
            "SELECT elyra.o.* FROM wildcard_alias_source AS o",
            vec!["id", "label"],
        ),
    ] {
        let mut result = c.query_iter(sql).await.unwrap();
        let names = result
            .columns_ref()
            .iter()
            .map(|column| column.name_str().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(names, expected_names, "{sql}");
        let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
        assert_eq!(rows.len(), 1, "{sql}");
    }

    for sql in [
        "SELECT mysql.t.* FROM information_schema.TABLES AS t LIMIT 1",
        "SELECT def.information_schema.t.* FROM information_schema.TABLES AS t LIMIT 1",
        "SELECT information_schema.TABLES.* FROM information_schema.TABLES AS t LIMIT 1",
        "SELECT information_schema.u.* FROM mysql.user AS u LIMIT 1",
        "SELECT def.mysql.u.* FROM mysql.user AS u LIMIT 1",
        "SELECT mysql.user.* FROM mysql.user AS u LIMIT 1",
        "SELECT mysql.o.* FROM elyra.wildcard_alias_source AS o",
        "SELECT def.elyra.o.* FROM elyra.wildcard_alias_source AS o",
        "SELECT elyra.wildcard_alias_source.* FROM elyra.wildcard_alias_source AS o",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "expected invalid schema-qualified alias for {sql}, got {error:?}"
        );
    }
}

#[tokio::test]
async fn catalog_wildcards_bind_to_one_same_named_join_relation() {
    const TABLE_FIELDS: [&str; 11] = [
        "TABLE_SCHEMA",
        "TABLE_NAME",
        "TABLE_TYPE",
        "ENGINE",
        "TABLE_ROWS",
        "DATA_LENGTH",
        "INDEX_LENGTH",
        "TABLE_COMMENT",
        "TABLE_COLLATION",
        "AUTO_INCREMENT",
        "CREATE_OPTIONS",
    ];

    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE TABLES (stored_id INT PRIMARY KEY, stored_label VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO TABLES VALUES (1, 'stored')")
        .await
        .unwrap();

    let plain_sql = "SELECT information_schema.TABLES.*
        FROM information_schema.TABLES
        JOIN TABLES ON TABLES.stored_id = 1
        WHERE information_schema.TABLES.TABLE_NAME = 'TABLES'";
    let mut result = c.query_iter(plain_sql).await.unwrap();
    let names = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, TABLE_FIELDS, "plain join metadata");
    let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
    assert_eq!(rows.len(), 1);

    let aggregate_sql = "SELECT information_schema.TABLES.*, COUNT(*) AS matching_rows
        FROM information_schema.TABLES
        JOIN TABLES ON TABLES.stored_id = 1
        WHERE information_schema.TABLES.TABLE_NAME = 'TABLES'
        GROUP BY information_schema.TABLES.TABLE_NAME";
    let mut result = c.query_iter(aggregate_sql).await.unwrap();
    let names = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect::<Vec<_>>();
    let mut aggregate_fields = TABLE_FIELDS.to_vec();
    aggregate_fields.push("matching_rows");
    assert_eq!(names, aggregate_fields, "aggregate join metadata");
    let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get::<i64, _>("matching_rows"), Some(1));

    let prepared_sql = "SELECT information_schema.TABLES.*
        FROM information_schema.TABLES
        JOIN TABLES ON TABLES.stored_id = 1
        WHERE information_schema.TABLES.TABLE_NAME = ?";
    let mut result = c.exec_iter(prepared_sql, ("TABLES",)).await.unwrap();
    let names = result
        .columns()
        .unwrap()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, TABLE_FIELDS, "native prepared metadata");
    let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn qualified_wildcards_reject_an_unselected_database() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE same_named_relation (id INT PRIMARY KEY, label VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO same_named_relation VALUES (1, 'stored')")
        .await
        .unwrap();

    for sql in [
        "SELECT elyra.same_named_relation.*
         FROM elyra.same_named_relation
         JOIN shadow.same_named_relation ON shadow.same_named_relation.id = 1",
        "SELECT elyra.same_named_relation.*, COUNT(*) AS matching_rows
         FROM elyra.same_named_relation
         JOIN shadow.same_named_relation ON shadow.same_named_relation.id = 1
         GROUP BY elyra.same_named_relation.id",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(ref error)
                if error.code == 1049 && error.message.contains("shadow")),
            "{sql}: expected unknown database, got {error:?}"
        );
    }

    let error = c
        .exec_iter(
            "SELECT elyra.same_named_relation.*
             FROM elyra.same_named_relation
             JOIN shadow.same_named_relation ON shadow.same_named_relation.id = ?",
            (1,),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, mysql_async::Error::Server(ref error)
            if error.code == 1049 && error.message.contains("shadow")),
        "prepared wildcard expected unknown database, got {error:?}"
    );
}

#[tokio::test]
async fn complete_virtual_relation_names_bind_in_correlated_subqueries() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE correlated_catalog_target (id INT PRIMARY KEY)")
        .await
        .unwrap();

    let names: Vec<String> = c
        .query(
            "SELECT information_schema.TABLES.TABLE_NAME
             FROM information_schema.TABLES
             JOIN mysql.user ON mysql.user.User = 'root'
             WHERE EXISTS (
                 SELECT 1
                 WHERE information_schema.TABLES.TABLE_NAME = 'correlated_catalog_target'
             )",
        )
        .await
        .unwrap();
    assert_eq!(names, ["correlated_catalog_target"]);
}

#[tokio::test]
async fn fully_qualified_join_identity_is_consistent_across_plans_and_mutations() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE qa (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE qb (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO qa VALUES (1, 10), (2, 20)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO qb VALUES (1), (2)")
        .await
        .unwrap();

    let joined: Vec<(i64, i64)> = c
        .query(
            "SELECT elyra.qa.id, elyra.qa.value
             FROM elyra.qa
             JOIN elyra.qb ON elyra.qa.id = elyra.qb.id
             ORDER BY elyra.qa.id",
        )
        .await
        .unwrap();
    assert_eq!(joined, [(1, 10), (2, 20)]);

    let short_qualified: Vec<(i64, i64)> = c
        .query(
            "SELECT qa.id, qa.value
             FROM elyra.qa
             JOIN elyra.qb ON qa.id = qb.id
             ORDER BY qa.id",
        )
        .await
        .unwrap();
    assert_eq!(short_qualified, [(1, 10), (2, 20)]);

    let aliased: Vec<(i64, i64)> = c
        .query(
            "SELECT elyra.q.id, elyra.q.value
             FROM elyra.qa AS q
             JOIN elyra.qb AS b ON elyra.q.id = elyra.b.id
             ORDER BY elyra.q.id",
        )
        .await
        .unwrap();
    assert_eq!(aliased, [(1, 10), (2, 20)]);

    let correlated: Vec<i64> = c
        .query(
            "SELECT elyra.qa.id
             FROM elyra.qa
             JOIN elyra.qb ON elyra.qa.id = elyra.qb.id
             WHERE EXISTS (SELECT 1 WHERE qa.id = 1)
             ORDER BY elyra.qa.id",
        )
        .await
        .unwrap();
    assert_eq!(correlated, [1]);

    let aliased_correlated: Vec<i64> = c
        .query(
            "SELECT elyra.q.id
             FROM elyra.qa AS q
             JOIN elyra.qb AS b ON elyra.q.id = elyra.b.id
             WHERE EXISTS (SELECT 1 WHERE elyra.q.id = 1)
             ORDER BY elyra.q.id",
        )
        .await
        .unwrap();
    assert_eq!(aliased_correlated, [1]);

    let shadowed: Vec<i64> = c
        .query(
            "SELECT elyra.qa.id FROM elyra.qa
             WHERE EXISTS (
                 SELECT 1 FROM qa WHERE elyra.qa.id = 2
             )
             ORDER BY elyra.qa.id",
        )
        .await
        .unwrap();
    assert_eq!(shadowed, [1, 2]);

    c.query_drop(
        "UPDATE elyra.qa AS q
         JOIN elyra.qb AS b ON elyra.q.id = elyra.b.id
         SET elyra.q.value = 35
         WHERE elyra.q.id = 1",
    )
    .await
    .unwrap();
    let aliased_update: i64 = c
        .query_first("SELECT value FROM qa WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(aliased_update, 35);

    c.query_drop(
        "UPDATE elyra.qa
         JOIN elyra.qb ON qa.id = qb.id
         SET qa.value = 40
         WHERE qa.id = 1",
    )
    .await
    .unwrap();
    let short_updated: i64 = c
        .query_first("SELECT value FROM qa WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(short_updated, 40);

    c.query_drop(
        "UPDATE elyra.qa
         JOIN elyra.qb ON elyra.qa.id = elyra.qb.id
         SET elyra.qa.value = 30
         WHERE elyra.qa.id = 1",
    )
    .await
    .unwrap();
    let updated: i64 = c
        .query_first("SELECT value FROM qa WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated, 30);

    c.query_drop(
        "DELETE elyra.qa
         FROM elyra.qa
         JOIN elyra.qb ON elyra.qa.id = elyra.qb.id
         WHERE elyra.qa.id = 2",
    )
    .await
    .unwrap();
    let remaining: Vec<i64> = c.query("SELECT id FROM qa ORDER BY id").await.unwrap();
    assert_eq!(remaining, [1]);

    c.query_drop("INSERT INTO qa VALUES (2, 20)").await.unwrap();
    c.query_drop(
        "DELETE qa
         FROM elyra.qa
         JOIN elyra.qb ON qa.id = qb.id
         WHERE qa.id = 2",
    )
    .await
    .unwrap();
    let remaining: Vec<i64> = c.query("SELECT id FROM qa ORDER BY id").await.unwrap();
    assert_eq!(remaining, [1]);
}

#[tokio::test]
async fn fully_qualified_wildcards_preserve_unaliased_view_identity() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE view_source (id INT PRIMARY KEY, label VARCHAR(20))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO view_source VALUES (1, 'one'), (2, 'two')")
        .await
        .unwrap();
    c.query_drop("CREATE VIEW qualified_view AS SELECT id, label FROM view_source")
        .await
        .unwrap();

    let rows: Vec<(i64, String)> = c
        .query("SELECT elyra.qualified_view.* FROM elyra.qualified_view ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, [(1, "one".into()), (2, "two".into())]);

    let count: i64 = c
        .query_first("SELECT COUNT(elyra.qualified_view.id) FROM elyra.qualified_view")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 2);

    let distinct: Vec<(i64, String)> = c
        .query(
            "SELECT DISTINCT elyra.qualified_view.*
             FROM elyra.qualified_view ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(distinct, [(1, "one".into()), (2, "two".into())]);

    let prepared_rows: Vec<mysql_async::Row> = c
        .exec_iter(
            "SELECT DISTINCT elyra.qualified_view.* FROM elyra.qualified_view",
            (),
        )
        .await
        .unwrap()
        .collect()
        .await
        .unwrap();
    assert_eq!(prepared_rows.len(), 2);

    let rollup_rows: Vec<mysql_async::Row> = c
        .query(
            "SELECT elyra.qualified_view.*, COUNT(*)
             FROM elyra.qualified_view
             GROUP BY id, label WITH ROLLUP",
        )
        .await
        .unwrap();
    assert!(!rollup_rows.is_empty());
}

#[tokio::test]
async fn quoted_dotted_relation_names_keep_identifier_boundaries() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE `dot.name` (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE dot_partner (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO `dot.name` VALUES (1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dot_partner VALUES (1)")
        .await
        .unwrap();

    let id: i64 = c
        .query_first(
            "SELECT `dot.name`.id
             FROM elyra.`dot.name`
             JOIN elyra.dot_partner
               ON `dot.name`.id = dot_partner.id",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, 1);
}

#[tokio::test]
async fn quoted_dotted_column_names_keep_identifier_boundaries() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE dotcol (id INT PRIMARY KEY, `a.b` INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE dotcol_partner (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dotcol VALUES (1, 10), (2, 20)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dotcol_partner VALUES (1), (2)")
        .await
        .unwrap();

    for (sql, expected_table) in [
        ("SELECT dotcol.* FROM dotcol ORDER BY id", "dotcol"),
        ("SELECT d.* FROM dotcol AS d ORDER BY id", "d"),
        ("SELECT d.* FROM dotcol AS d JOIN dotcol_partner AS p ON p.id = d.id ORDER BY d.id", "d"),
        ("SELECT d.*, COUNT(*) AS n FROM dotcol AS d JOIN dotcol_partner AS p ON p.id = d.id GROUP BY d.id, d.`a.b` ORDER BY d.id", "d"),
        ("SELECT d.*, ROW_NUMBER() OVER (ORDER BY d.id) AS rn FROM dotcol AS d ORDER BY d.id", "d"),
        ("SELECT d.id, d.`a.b`, ROW_NUMBER() OVER (ORDER BY d.id) AS rn FROM dotcol AS d ORDER BY d.id", "d"),
        ("SELECT d.id, d.`a.b` FROM dotcol AS d JOIN dotcol_partner AS p ON p.id = d.id ORDER BY d.id", "d"),
    ] {
        let mut result = c
            .query_iter(sql)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
        let columns = result.columns_ref();
        assert_eq!(columns[0].name_str(), "id", "{sql}");
        assert_eq!(columns[1].name_str(), "a.b", "{sql}");
        assert_eq!(columns[0].table_str(), expected_table, "{sql}");
        assert_eq!(columns[1].table_str(), expected_table, "{sql}");
        let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
        assert_eq!(rows.len(), 2, "{sql}");
        assert_eq!(rows[0].get::<i64, _>("a.b"), Some(10), "{sql}");
        assert_eq!(rows[1].get::<i64, _>("a.b"), Some(20), "{sql}");
    }
}

#[tokio::test]
async fn qualified_dotted_columns_never_collide_with_flattened_names() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE boundary_t (
            id INT PRIMARY KEY,
            `a.b` INT,
            `boundary_t.a.b` INT,
            `elyra.boundary_t.id` INT
        )",
    )
    .await
    .unwrap();
    c.query_drop("CREATE TABLE boundary_partner (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO boundary_t VALUES (1, 10, 99, 777)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO boundary_partner VALUES (1)")
        .await
        .unwrap();

    let value: i64 = c
        .query_first(
            "SELECT boundary_t.`a.b`
             FROM boundary_t
             WHERE boundary_t.`a.b` = 10",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, 10);

    let sum: i64 = c
        .query_first("SELECT SUM(boundary_t.`a.b`) FROM boundary_t")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sum, 10);

    let quoted_identifier: i64 = c
        .query_first(
            "SELECT `elyra.boundary_t.id`
             FROM boundary_t
             JOIN boundary_partner ON boundary_t.id = boundary_partner.id",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(quoted_identifier, 777);
}

#[tokio::test]
async fn correlated_set_operation_arms_bind_the_outer_scope_independently() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE set_outer (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO set_outer VALUES (1), (2)")
        .await
        .unwrap();

    for sql in [
        "SELECT o.id FROM set_outer AS o
         WHERE EXISTS (
             SELECT 1 WHERE 0
             UNION ALL
             SELECT 1 WHERE o.id = 2
         ) ORDER BY o.id",
        "SELECT elyra.set_outer.id FROM elyra.set_outer
         WHERE EXISTS (
             SELECT 1 WHERE elyra.set_outer.id = 2
             INTERSECT
             SELECT 1 WHERE elyra.set_outer.id = 2
         ) ORDER BY elyra.set_outer.id",
        "SELECT o.id FROM set_outer AS o
         WHERE EXISTS (
             SELECT 1 WHERE o.id = 2
             EXCEPT
             SELECT 1 WHERE 0
         ) ORDER BY o.id",
        "SELECT o.id FROM set_outer AS o
         WHERE EXISTS (
             SELECT 1 FROM set_outer AS o WHERE o.id = 99
             UNION ALL
             SELECT 1 WHERE o.id = 2
         ) ORDER BY o.id",
        "SELECT o.id FROM set_outer AS o
         WHERE EXISTS (
             SELECT 1 WHERE 0
             UNION ALL
             SELECT 1 WHERE EXISTS (
                 SELECT 1 WHERE o.id = 2
             )
         ) ORDER BY o.id",
    ] {
        let ids: Vec<i64> = c.query(sql).await.unwrap();
        assert_eq!(ids, [2], "{sql}");
    }
}

#[tokio::test]
async fn query_level_order_by_uses_the_local_relation_scope() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE order_outer (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE order_inner (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO order_outer VALUES (1), (2)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO order_inner VALUES (1, 10), (2, 20)")
        .await
        .unwrap();

    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT o.id,
                    (SELECT o.value
                     FROM order_inner AS o
                     ORDER BY o.id DESC LIMIT 1)
             FROM order_outer AS o
             ORDER BY o.id",
        )
        .await
        .unwrap();
    assert_eq!(rows, [(1, 20), (2, 20)]);
}

#[tokio::test]
async fn quoted_relation_names_do_not_collide_with_qualified_suffixes() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE name (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE `dot.name` (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO name VALUES (1)").await.unwrap();
    c.query_drop("INSERT INTO `dot.name` VALUES (1)")
        .await
        .unwrap();

    let ids: Vec<i64> = c
        .query(
            "SELECT name.id FROM name
             JOIN `dot.name` ON name.id = `dot.name`.id",
        )
        .await
        .unwrap();
    assert_eq!(ids, [1]);

    c.query_drop(
        "UPDATE name JOIN `dot.name` ON name.id = `dot.name`.id
         SET name.id = 2 WHERE `dot.name`.id = 1",
    )
    .await
    .unwrap();
    let ids: Vec<i64> = c.query("SELECT id FROM name").await.unwrap();
    assert_eq!(ids, [2]);

    let joined: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM name
             JOIN `dot.name` ON 1 = 1 WHERE `dot.name`.id = 1",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(joined, 1);

    let result = c
        .query_iter(
            "DELETE `dot.name` FROM name
             JOIN `dot.name` ON 1 = 1 WHERE `dot.name`.id = 1",
        )
        .await
        .unwrap();
    assert_eq!(result.affected_rows(), 1);
    result.drop_result().await.unwrap();
    let count: i64 = c
        .query_first("SELECT COUNT(*) FROM `dot.name`")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn duplicate_mutation_aliases_are_rejected_before_writes() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE duplicate_alias_a (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE duplicate_alias_b (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO duplicate_alias_a VALUES (1, 10)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO duplicate_alias_b VALUES (1, 20)")
        .await
        .unwrap();

    for sql in [
        "UPDATE duplicate_alias_a AS x
         JOIN duplicate_alias_b AS x ON x.id = x.id
         SET x.value = 99",
        "DELETE x FROM duplicate_alias_a AS x
         JOIN duplicate_alias_b AS x ON x.id = x.id",
        "UPDATE duplicate_alias_a AS x
         JOIN (SELECT id FROM duplicate_alias_b) AS x ON 1 = 1
         SET x.value = 99",
        "DELETE x FROM duplicate_alias_a AS x
         JOIN (SELECT id FROM duplicate_alias_b) AS x ON 1 = 1",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "{sql}: {error:?}"
        );
    }

    let a: i64 = c
        .query_first("SELECT value FROM duplicate_alias_a WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    let b: i64 = c
        .query_first("SELECT value FROM duplicate_alias_b WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((a, b), (10, 20));
}

#[tokio::test]
async fn mutation_target_mapping_preserves_structured_aliases() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE case_target (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE case_partner (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO case_target VALUES (1, 10)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO case_partner VALUES (1, 40)")
        .await
        .unwrap();

    c.query_drop(
        "UPDATE case_target AS X
         JOIN case_partner AS Y ON X.id = Y.id
         SET X.value = 20",
    )
    .await
    .unwrap();
    c.query_drop(
        "UPDATE case_target AS `X.Dot`
         JOIN case_partner AS `Y.Dot` ON `X.Dot`.id = `Y.Dot`.id
         SET `X.Dot`.value = 30",
    )
    .await
    .unwrap();
    let value: i64 = c
        .query_first("SELECT value FROM case_target WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, 30);

    let result = c
        .query_iter(
            "DELETE `Y.Dot` FROM case_target AS `X.Dot`
             JOIN case_partner AS `Y.Dot` ON `X.Dot`.id = `Y.Dot`.id",
        )
        .await
        .unwrap();
    assert_eq!(result.affected_rows(), 1);
    result.drop_result().await.unwrap();
    let remaining: i64 = c
        .query_first("SELECT COUNT(*) FROM case_partner")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn delete_using_reads_rows_from_the_using_scope() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE using_target (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE using_partner (id INT PRIMARY KEY, target_id INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_target VALUES (1), (2), (99)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_partner VALUES (99, 1)")
        .await
        .unwrap();

    let result = c
        .query_iter(
            "DELETE FROM using_target
             USING using_target
             JOIN using_partner ON using_target.id = using_partner.target_id
             WHERE using_partner.id = 99",
        )
        .await
        .unwrap();
    assert_eq!(result.affected_rows(), 1);
    result.drop_result().await.unwrap();

    let ids: Vec<i64> = c
        .query("SELECT id FROM using_target ORDER BY id")
        .await
        .unwrap();
    assert_eq!(ids, [2, 99]);

    c.query_drop("CREATE TABLE using_a (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE using_b (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE using_link (
            id INT PRIMARY KEY,
            a_id INT,
            b_id INT
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO using_a VALUES (1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_b VALUES (2)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_link VALUES (99, 1, 2)")
        .await
        .unwrap();

    let result = c
        .query_iter(
            "DELETE FROM using_a, using_b
             USING using_a
             JOIN using_link ON using_a.id = using_link.a_id
             JOIN using_b ON using_b.id = using_link.b_id
             WHERE using_link.id = 99",
        )
        .await
        .unwrap();
    assert_eq!(result.affected_rows(), 2);
    result.drop_result().await.unwrap();
    let a: i64 = c
        .query_first("SELECT COUNT(*) FROM using_a")
        .await
        .unwrap()
        .unwrap();
    let b: i64 = c
        .query_first("SELECT COUNT(*) FROM using_b")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((a, b), (0, 0));
}

#[tokio::test]
async fn delete_using_preserves_foreign_keys_and_after_triggers() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop("CREATE TABLE using_restrict_parent (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE using_restrict_child (
            id INT PRIMARY KEY,
            parent_id INT,
            CONSTRAINT fk_using_restrict
                FOREIGN KEY (parent_id) REFERENCES using_restrict_parent(id)
        )",
    )
    .await
    .unwrap();
    c.query_drop("CREATE TABLE using_restrict_match (id INT PRIMARY KEY, parent_id INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_restrict_parent VALUES (1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_restrict_child VALUES (1, 1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_restrict_match VALUES (1, 1)")
        .await
        .unwrap();

    let error = c
        .query_drop(
            "DELETE FROM using_restrict_parent
             USING using_restrict_parent
             JOIN using_restrict_match
               ON using_restrict_parent.id = using_restrict_match.parent_id
             WHERE using_restrict_match.id = 1",
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("1451"), "{error}");
    let counts: (i64, i64) = c
        .query_first(
            "SELECT
                (SELECT COUNT(*) FROM using_restrict_parent),
                (SELECT COUNT(*) FROM using_restrict_child)",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(counts, (1, 1));

    c.query_drop("CREATE TABLE using_cascade_parent (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE using_cascade_child (
            id INT PRIMARY KEY,
            parent_id INT,
            CONSTRAINT fk_using_cascade
                FOREIGN KEY (parent_id) REFERENCES using_cascade_parent(id)
                ON DELETE CASCADE
        )",
    )
    .await
    .unwrap();
    c.query_drop("CREATE TABLE using_cascade_match (id INT PRIMARY KEY, parent_id INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE using_delete_audit (parent_id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TRIGGER audit_using_delete
         AFTER DELETE ON using_cascade_parent
         FOR EACH ROW INSERT INTO using_delete_audit VALUES (OLD.id)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO using_cascade_parent VALUES (2)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_cascade_child VALUES (2, 2)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO using_cascade_match VALUES (2, 2)")
        .await
        .unwrap();

    let result = c
        .query_iter(
            "DELETE FROM using_cascade_parent
             USING using_cascade_parent
             JOIN using_cascade_match
               ON using_cascade_parent.id = using_cascade_match.parent_id
             WHERE using_cascade_match.id = 2",
        )
        .await
        .unwrap();
    assert_eq!(result.affected_rows(), 1);
    result.drop_result().await.unwrap();
    let counts: (i64, i64, i64) = c
        .query_first(
            "SELECT
                (SELECT COUNT(*) FROM using_cascade_parent),
                (SELECT COUNT(*) FROM using_cascade_child),
                (SELECT COUNT(*) FROM using_delete_audit)",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(counts, (0, 0, 1));

    c.query_drop("CREATE TABLE using_self_target (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE using_self_audit (parent_id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TRIGGER audit_using_self_delete
         AFTER DELETE ON using_self_target
         FOR EACH ROW INSERT INTO using_self_audit VALUES (OLD.id)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO using_self_target VALUES (3)")
        .await
        .unwrap();

    let result = c
        .query_iter(
            "DELETE FROM a, b
             USING using_self_target AS a
             JOIN using_self_target AS b ON a.id = b.id
             WHERE a.id = 3",
        )
        .await
        .unwrap();
    assert_eq!(result.affected_rows(), 1);
    result.drop_result().await.unwrap();
    let counts: (i64, i64) = c
        .query_first(
            "SELECT
                (SELECT COUNT(*) FROM using_self_target),
                (SELECT COUNT(*) FROM using_self_audit)",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(counts, (0, 1));

    c.query_drop("INSERT INTO using_self_target VALUES (4), (5)")
        .await
        .unwrap();
    let result = c
        .query_iter(
            "DELETE FROM a, b
             USING using_self_target AS a
             JOIN using_self_target AS b ON a.id <> b.id
             WHERE a.id = 4 AND b.id = 5",
        )
        .await
        .unwrap();
    assert_eq!(result.affected_rows(), 2);
    result.drop_result().await.unwrap();
    let counts: (i64, i64) = c
        .query_first(
            "SELECT
                (SELECT COUNT(*) FROM using_self_target),
                (SELECT COUNT(*) FROM using_self_audit)",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(counts, (0, 3));
}

#[tokio::test]
async fn relation_aliases_hide_original_names_in_all_expression_paths() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE hidden_original (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE hidden_partner (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO hidden_original VALUES (1, 10)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO hidden_partner VALUES (1)")
        .await
        .unwrap();

    for sql in [
        "SELECT hidden_original.id FROM hidden_original AS x",
        "SELECT hidden_original.id FROM elyra.hidden_original AS x",
        "SELECT x.id FROM hidden_original AS x WHERE hidden_original.id = 1",
        "SELECT hidden_original.id FROM hidden_original AS x
         JOIN hidden_partner AS p ON p.id = x.id",
        "SELECT x.id FROM hidden_original AS x
         JOIN hidden_partner AS p ON p.id = x.id
         WHERE hidden_original.id = 1",
        "UPDATE hidden_original AS x
         SET x.value = 99 WHERE hidden_original.id = 1",
        "UPDATE hidden_original AS x
         SET x.value = 99 ORDER BY hidden_original.id LIMIT 1",
        "UPDATE hidden_original AS x
         JOIN hidden_partner AS p ON p.id = x.id
         SET x.value = 99 WHERE hidden_original.id = 1",
        "DELETE x FROM hidden_original AS x
         WHERE hidden_original.id = 1",
        "DELETE FROM hidden_original AS x
         ORDER BY hidden_original.id LIMIT 1",
        "DELETE x FROM hidden_original AS x
         JOIN hidden_partner AS p ON p.id = x.id
         WHERE hidden_original.id = 1",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "{sql}: {error:?}"
        );
    }

    let value: i64 = c
        .query_first("SELECT value FROM hidden_original WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, 10);
}

#[tokio::test]
async fn alias_hiding_honors_visible_self_joins_and_nested_expressions() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE self_alias (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO self_alias VALUES (1, 10)")
        .await
        .unwrap();

    let id: i64 = c
        .query_first(
            "SELECT self_alias.id
             FROM self_alias AS x
             JOIN self_alias ON self_alias.id = x.id",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, 1);

    for sql in [
        "SELECT CASE WHEN self_alias.id = 1 THEN x.value END
         FROM self_alias AS x",
        "SELECT CAST(self_alias.value AS SIGNED)
         FROM self_alias AS x",
        "SELECT x.id FROM self_alias AS x
         WHERE self_alias.value LIKE '1%'",
        "SELECT ROW_NUMBER() OVER (ORDER BY self_alias.id)
         FROM self_alias AS x",
        "SELECT ROW_NUMBER() OVER w FROM self_alias AS x
         WINDOW w AS (ORDER BY self_alias.id)",
        "UPDATE self_alias AS x
         SET x.value = CASE WHEN self_alias.id = 1 THEN 99 ELSE x.value END",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "{sql}: {error:?}"
        );
    }
    let value: i64 = c
        .query_first("SELECT value FROM self_alias WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, 10);
}

#[tokio::test]
async fn duplicate_select_aliases_are_rejected() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE select_alias_a (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE select_alias_b (id INT PRIMARY KEY)")
        .await
        .unwrap();

    for sql in ["SELECT * FROM select_alias_a AS dup
         JOIN select_alias_b AS dup ON 1 = 1"]
    {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "{sql}: {error:?}"
        );
    }
}

#[tokio::test]
async fn qualified_join_predicates_preserve_binary_collation() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE bin_first (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE bin_second (
            id INT PRIMARY KEY,
            code VARCHAR(8) COLLATE utf8mb4_bin
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO bin_first VALUES (1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO bin_second VALUES (1, 'x')")
        .await
        .unwrap();

    let count: i64 = c
        .query_first(
            "SELECT COUNT(*)
             FROM bin_first
             JOIN bin_second ON bin_first.id = bin_second.id
             WHERE bin_second.code = 'X'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn fully_qualified_inner_relations_shadow_outer_join_relations() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE shadow_qa (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE shadow_qb (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO shadow_qa VALUES (1), (2)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO shadow_qb VALUES (1), (2)")
        .await
        .unwrap();

    let ids: Vec<i64> = c
        .query(
            "SELECT elyra.shadow_qa.id
             FROM elyra.shadow_qa
             JOIN elyra.shadow_qb
               ON elyra.shadow_qb.id = elyra.shadow_qa.id
             WHERE EXISTS (
                 SELECT 1 FROM elyra.shadow_qa
                 WHERE elyra.shadow_qa.id = 2
             )
             ORDER BY elyra.shadow_qa.id",
        )
        .await
        .unwrap();
    assert_eq!(ids, [1, 2]);
}

#[tokio::test]
async fn selected_database_names_catalog_rows_for_the_session() {
    let srv = TestServer::start().await;
    let mut c = srv.conn_to_database("application_test").await;
    c.query_drop("CREATE TABLE migrations (id INT PRIMARY KEY)")
        .await
        .unwrap();

    let database: String = c.query_first("SELECT DATABASE()").await.unwrap().unwrap();
    assert_eq!(database, "application_test");

    let exists: i64 = c
        .query_first(
            "SELECT EXISTS (
                SELECT 1 FROM information_schema.tables
                WHERE table_schema = 'application_test'
                  AND table_name = 'migrations'
                  AND table_type = 'BASE TABLE'
            )",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exists, 1);

    let exists: i64 = c
        .query_first(
            "SELECT EXISTS (
                SELECT 1 FROM information_schema.tables
                WHERE table_schema = DATABASE()
                  AND table_name = 'migrations'
            )",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exists, 1);

    c.query_drop("USE switched_test").await.unwrap();
    let database: String = c.query_first("SELECT DATABASE()").await.unwrap().unwrap();
    assert_eq!(database, "switched_test");
    let schemas: Vec<String> = c.query("SHOW DATABASES").await.unwrap();
    assert_eq!(schemas, vec!["information_schema", "switched_test"]);
}

#[tokio::test]
async fn from_schema_qualifiers_must_match_the_selected_database() {
    let srv = TestServer::start().await;
    let mut c = srv.conn_to_database("tenant_test").await;

    c.query_drop("CREATE TABLE schema_left (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE schema_right (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO schema_left VALUES (1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO schema_right VALUES (1)")
        .await
        .unwrap();
    c.query_drop("CREATE VIEW schema_view AS SELECT id FROM schema_left")
        .await
        .unwrap();

    let id: i64 = c
        .query_first("SELECT id FROM tenant_test.schema_left")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, 1);

    c.query_drop(
        "EXPLAIN WITH RECURSIVE seq(n) AS (
             SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 2
         )
         SELECT n FROM seq",
    )
    .await
    .unwrap();

    let id: i64 = c
        .query_first("SELECT id FROM tenant_test.schema_view")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, 1);

    let catalog_rows: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.tables
             WHERE table_schema = 'tenant_test' AND table_name = 'schema_left'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(catalog_rows, 1);

    let id: i64 = c
        .query_first(
            "SELECT l.id
             FROM tenant_test.schema_left AS l
             JOIN tenant_test.schema_right AS r ON r.id = l.id",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, 1);

    // A schema-qualified name is a physical relation, not a reference to a
    // same-named CTE in the query scope.
    let id: i64 = c
        .query_first(
            "WITH schema_left AS (SELECT 99 AS id)
             SELECT id FROM tenant_test.schema_left",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, 1);

    for sql in [
        "SELECT id FROM missing_database.schema_left",
        "SELECT l.id FROM schema_left AS l
         JOIN missing_database.schema_right AS r ON r.id = l.id",
        "SELECT id FROM (
             SELECT id FROM missing_database.schema_left
         ) AS nested_schema_source",
        "SELECT id FROM schema_left
         UNION ALL SELECT id FROM missing_database.schema_right",
        "WITH schema_left AS (SELECT 99 AS id)
         SELECT id FROM missing_database.schema_left",
        "SELECT id FROM missing_database.schema_view",
    ] {
        let error = match c.query_drop(sql).await {
            Err(error) => error,
            Ok(()) => panic!("{sql}: expected MySQL error 1049"),
        };
        match error {
            mysql_async::Error::Server(error) => {
                assert_eq!(error.code, 1049, "{sql}: {error:?}");
                assert!(
                    error.message.contains("missing_database"),
                    "{sql}: {error:?}"
                );
            }
            other => panic!("{sql}: expected a server error, got {other:?}"),
        }
    }

    // Match MySQL/Linux database-name semantics; system schemas remain
    // case-insensitive through their dedicated virtual-relation path.
    let error = c
        .query_drop("SELECT id FROM TENANT_TEST.schema_left")
        .await
        .unwrap_err();
    assert!(
        matches!(error, mysql_async::Error::Server(error) if error.code == 1049),
        "a differently-cased physical database name must not be discarded"
    );

    let error = c
        .query_drop("SELECT id FROM def.tenant_test.schema_left")
        .await
        .unwrap_err();
    assert!(
        matches!(error, mysql_async::Error::Server(error) if error.code == 1064),
        "an excessive table-name prefix must be a syntax error"
    );

    let one: i64 = c.query_first("SELECT 1").await.unwrap().unwrap();
    assert_eq!(one, 1);
}

#[tokio::test]
async fn mutation_and_ddl_schema_qualifiers_cannot_target_the_selected_database() {
    let srv = TestServer::start().await;
    let mut c = srv.conn_to_database("tenant_mutations").await;

    c.query_drop("CREATE TABLE victim (id INT PRIMARY KEY, payload INT NOT NULL)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO victim VALUES (1, 10)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE helper (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO helper VALUES (1)").await.unwrap();
    c.query_drop("CREATE VIEW victim_view AS SELECT id, payload FROM victim")
        .await
        .unwrap();
    c.query_drop("CREATE INDEX base_idx ON victim (payload)")
        .await
        .unwrap();
    c.query_drop("CREATE MATERIALIZED VIEW victim_mv AS SELECT id FROM victim")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE auto_refresh_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO auto_refresh_source VALUES (1)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE MATERIALIZED VIEW auto_refresh_mv AS \
         SELECT id FROM auto_refresh_source",
    )
    .await
    .unwrap();
    c.query_drop("CREATE INDEX refresh_marker ON auto_refresh_mv (id)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO auto_refresh_source VALUES (2)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE cte_refresh_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO cte_refresh_source VALUES (1)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE MATERIALIZED VIEW cte_refresh_mv AS \
         SELECT id FROM cte_refresh_source",
    )
    .await
    .unwrap();
    c.query_drop("CREATE INDEX cte_refresh_marker ON cte_refresh_mv (id)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO cte_refresh_source VALUES (2)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE partition_target (id INT PRIMARY KEY)
         PARTITION BY RANGE (id) (
             PARTITION p0 VALUES LESS THAN (10),
             PARTITION pmax VALUES LESS THAN (MAXVALUE)
         )",
    )
    .await
    .unwrap();
    c.query_drop("CREATE TABLE load_target (id INT PRIMARY KEY, payload INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE dangling_dependency (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE VIEW dangling_view AS
         SELECT id FROM dangling_dependency",
    )
    .await
    .unwrap();
    c.query_drop("DROP TABLE dangling_dependency")
        .await
        .unwrap();
    let load_path = std::env::temp_dir().join(format!(
        "elyrasql-schema-load-{}-{}.tsv",
        std::process::id(),
        srv.port
    ));
    std::fs::write(&load_path, "7\t70\n").unwrap();

    for (target, code) in [
        ("missing_database.load_target", 1049),
        ("def.tenant_mutations.load_target", 1064),
    ] {
        let sql = format!(
            "LOAD DATA INFILE '{}' INTO TABLE {target}",
            load_path.display()
        );
        let error = match c.query_drop(&sql).await {
            Err(error) => error,
            Ok(()) => panic!("{sql}: expected MySQL error {code}"),
        };
        assert!(
            matches!(error, mysql_async::Error::Server(ref error) if error.code == code),
            "{sql}: expected MySQL error {code}, got {error:?}"
        );
    }

    let missing_join_error = c
        .query_drop(
            "SELECT * FROM auto_refresh_mv AS mv
             JOIN no_such_auto_refresh_table AS missing ON missing.id = mv.id",
        )
        .await
        .unwrap_err();
    assert!(matches!(missing_join_error, mysql_async::Error::Server(_)));
    let missing_nested_error = c
        .query_drop(
            "SELECT * FROM auto_refresh_mv AS mv
             WHERE EXISTS (
                 SELECT 1 FROM no_such_nested_refresh_table AS missing
                 WHERE missing.id = mv.id
             )",
        )
        .await
        .unwrap_err();
    assert!(matches!(
        missing_nested_error,
        mysql_async::Error::Server(_)
    ));
    for sql in [
        "SELECT no_such_column FROM auto_refresh_mv",
        "SELECT * FROM auto_refresh_mv AS mv
         JOIN information_schema.no_such_view AS missing ON 1 = 1",
        "SELECT * FROM auto_refresh_mv AS mv
         JOIN dangling_view AS dangling ON dangling.id = mv.id",
    ] {
        assert!(
            c.query_drop(sql).await.is_err(),
            "{sql}: expected failure before materialized-view refresh"
        );
    }
    let auto_refresh_indexes: Vec<String> = c
        .query("SHOW INDEX FROM auto_refresh_mv")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(auto_refresh_indexes
        .iter()
        .any(|name| name == "refresh_marker"));

    c.query_drop("START TRANSACTION").await.unwrap();
    c.query_drop("INSERT INTO victim VALUES (2, 20)")
        .await
        .unwrap();
    assert!(c
        .query_drop("SELECT no_such_column FROM auto_refresh_mv")
        .await
        .is_err());
    let staged_payload: i64 = c
        .query_first("SELECT payload FROM victim WHERE id = 2")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        staged_payload, 20,
        "auto-refresh rollback must preserve earlier transaction writes"
    );
    let transactional_indexes: Vec<String> = c
        .query("SHOW INDEX FROM auto_refresh_mv")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(transactional_indexes
        .iter()
        .any(|name| name == "refresh_marker"));
    c.query_drop("ROLLBACK").await.unwrap();
    let rolled_back_rows: i64 = c
        .query_first("SELECT COUNT(*) FROM victim WHERE id = 2")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rolled_back_rows, 0);

    for sql in [
        "CREATE VIEW invalid_virtual_view AS
         SELECT * FROM information_schema.no_such_view",
        "CREATE VIEW invalid_mysql_view AS
         SELECT * FROM mysql.no_such_view",
        "CREATE VIEW invalid_dangling_view AS
         SELECT * FROM dangling_view",
        "CREATE VIEW invalid_column_view AS
         SELECT no_such_column FROM victim",
        "CREATE VIEW invalid_table_expr AS TABLE missing_database.victim",
        "EXPLAIN SELECT * FROM information_schema.no_such_view",
    ] {
        assert!(c.query_drop(sql).await.is_err(), "{sql}: expected failure");
    }

    for (sql, code, state) in [
        (
            "UPDATE victim SET payload = 99
             WHERE missing_database.victim.id = 1",
            1054,
            "42S22",
        ),
        (
            "UPDATE victim SET payload = missing_database.victim.payload + 1
             WHERE id = 1",
            1054,
            "42S22",
        ),
        (
            "UPDATE victim SET payload = 99
             ORDER BY missing_database.victim.id LIMIT 1",
            1054,
            "42S22",
        ),
        (
            "DELETE FROM victim WHERE missing_database.victim.id = 1",
            1054,
            "42S22",
        ),
        (
            "DELETE FROM victim ORDER BY missing_database.victim.id LIMIT 1",
            1054,
            "42S22",
        ),
        (
            "DELETE missing_database.victim
             FROM victim JOIN helper ON helper.id = victim.id
             WHERE victim.id = 1",
            1109,
            "42S02",
        ),
        (
            "UPDATE victim JOIN helper ON helper.id = victim.id
             SET def.tenant_mutations.victim.payload = 99
             WHERE victim.id = 1",
            1064,
            "42000",
        ),
        (
            "INSERT INTO victim VALUES (1, 300)
             ON DUPLICATE KEY UPDATE missing_database.victim.payload = VALUES(payload)",
            1054,
            "42S22",
        ),
        (
            "INSERT INTO victim VALUES (1, 300)
             ON DUPLICATE KEY UPDATE
                 payload = missing_database.victim.payload + 1",
            1054,
            "42S22",
        ),
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(ref error)
                if error.code == code && error.state == state),
            "{sql}: expected {code}/{state}, got {error:?}"
        );
        let row: (i64, i64) = c
            .query_first("SELECT id, payload FROM victim WHERE id = 1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row, (1, 10), "{sql}: rejected mutation changed victim");
    }
    let prepared_error = c
        .exec_drop(
            "UPDATE victim
             SET missing_database.victim.payload = ? WHERE id = 1",
            (99,),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(prepared_error, mysql_async::Error::Server(ref error)
            if error.code == 1054 && error.state == "42S22"),
        "prepared target expected 1054/42S22, got {prepared_error:?}"
    );
    let row: (i64, i64) = c
        .query_first("SELECT id, payload FROM victim WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row, (1, 10));

    c.query_drop(
        "CREATE TABLE atomic_victim (
             id INT PRIMARY KEY,
             payload INT NOT NULL
         )",
    )
    .await
    .unwrap();
    let atomic_error = c
        .query_drop(
            "ALTER TABLE atomic_victim
             ADD COLUMN leaked INT DEFAULT 7,
             ADD INDEX leaked_idx (payload),
             ADD CONSTRAINT fk_bad
                 FOREIGN KEY (payload) REFERENCES missing_database.victim (id)",
        )
        .await
        .unwrap_err();
    assert!(matches!(
        atomic_error,
        mysql_async::Error::Server(ref error) if error.code == 1049
    ));
    let leaked_columns: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.columns
             WHERE table_schema = 'tenant_mutations'
               AND table_name = 'atomic_victim'
               AND column_name = 'leaked'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(leaked_columns, 0, "failed ALTER leaked an earlier column");
    let atomic_indexes: Vec<String> = c
        .query("SHOW INDEX FROM atomic_victim")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(
        atomic_indexes.iter().all(|name| name != "leaked_idx"),
        "failed ALTER leaked an earlier index: {atomic_indexes:?}"
    );

    for sql in [
        "INSERT INTO missing_database.victim VALUES (2, 20)",
        "INSERT INTO missing_database.victim SELECT 2, 20",
        "UPDATE missing_database.victim SET payload = 99 WHERE id = 1",
        "UPDATE missing_database.victim AS v
             JOIN victim AS local ON local.id = v.id
         SET v.payload = 99",
        "DELETE FROM missing_database.victim WHERE id = 1",
        "DELETE v FROM missing_database.victim AS v
             JOIN victim AS local ON local.id = v.id",
        "CREATE TABLE missing_database.created_wrong (id INT PRIMARY KEY)",
        "ALTER TABLE missing_database.victim ADD COLUMN corrupted INT",
        "ALTER TABLE victim RENAME TO missing_database.renamed",
        "RENAME TABLE missing_database.victim TO renamed",
        "RENAME TABLE victim TO missing_database.renamed",
        "ALTER TABLE missing_database.victim RENAME INDEX base_idx TO renamed_idx",
        "DROP INDEX base_idx ON missing_database.victim",
        "ALTER TABLE missing_database.victim DROP INDEX base_idx",
        "CREATE INDEX wrong_idx ON missing_database.victim (payload)",
        "CREATE TABLE copied_wrong LIKE missing_database.victim",
        "CREATE TABLE child_wrong (
             id INT PRIMARY KEY,
             victim_id INT,
             FOREIGN KEY (victim_id) REFERENCES missing_database.victim (id)
         )",
        "ALTER TABLE victim ADD CONSTRAINT fk_wrong
             FOREIGN KEY (payload) REFERENCES missing_database.victim (id)",
        "TRUNCATE TABLE missing_database.victim",
        "DROP TABLE missing_database.victim",
        "CREATE VIEW missing_database.created_view AS SELECT id FROM victim",
        "CREATE VIEW invalid_source_view
             AS SELECT id FROM missing_database.victim",
        "CREATE VIEW invalid_derived_view AS
             SELECT id FROM (SELECT id FROM missing_database.victim) AS nested_source",
        "CREATE VIEW invalid_union_view AS
             SELECT id FROM victim
             UNION ALL SELECT id FROM missing_database.victim",
        "CREATE VIEW invalid_scalar_view AS
             SELECT (SELECT id FROM missing_database.victim LIMIT 1) AS id",
        "CREATE VIEW invalid_case_view AS
             SELECT CASE WHEN 1 = 1 THEN (
                 SELECT id FROM missing_database.victim LIMIT 1
             ) ELSE 0 END AS id",
        "DROP VIEW missing_database.victim_view",
        "CREATE MATERIALIZED VIEW missing_database.mv_wrong
             AS SELECT id FROM victim",
        "REFRESH MATERIALIZED VIEW missing_database.victim_mv",
        "DROP MATERIALIZED VIEW missing_database.victim_mv",
        "SELECT * FROM missing_database.auto_refresh_mv",
        "SELECT * FROM auto_refresh_mv AS mv
             JOIN missing_database.victim AS bad ON bad.id = mv.id",
        "CREATE TABLE missing_database.partition_wrong (id INT PRIMARY KEY)
             PARTITION BY RANGE (id) (
                 PARTITION p0 VALUES LESS THAN (10),
                 PARTITION pmax VALUES LESS THAN (MAXVALUE)
             )",
        "ALTER TABLE missing_database.partition_target TRUNCATE PARTITION p0",
        "SHOW CREATE TABLE missing_database.victim",
        "SHOW COLUMNS FROM missing_database.victim",
        "SHOW INDEX FROM missing_database.victim",
        "SHOW KEYS FROM missing_database.victim",
        "SHOW TABLES FROM missing_database",
        "SHOW TABLE STATUS FROM missing_database",
        "SHOW INDEX FROM victim FROM missing_database",
        "CREATE FULLTEXT INDEX wrong_ft
             ON missing_database.victim (payload)",
        "EXPLAIN missing_database.victim",
        "EXPLAIN SELECT id FROM missing_database.victim",
        "EXPLAIN SELECT id FROM
             (SELECT id FROM missing_database.victim) AS nested_source",
        "EXPLAIN SELECT (SELECT id FROM missing_database.victim LIMIT 1)",
    ] {
        let error = match c.query_drop(sql).await {
            Err(error) => error,
            Ok(()) => panic!("{sql}: expected MySQL error 1049"),
        };
        assert!(
            matches!(error, mysql_async::Error::Server(ref error) if error.code == 1049),
            "{sql}: expected MySQL error 1049, got {error:?}"
        );
    }

    let rows: Vec<(i64, i64)> = c
        .query("SELECT id, payload FROM victim ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, [(1, 10)], "rejected writes must not change victim");

    let corrupted_columns: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.columns
             WHERE table_schema = 'tenant_mutations'
               AND table_name = 'victim'
               AND column_name = 'corrupted'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        corrupted_columns, 0,
        "rejected ALTER must not change victim"
    );
    let invalid_view_count: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.views
             WHERE table_schema = 'tenant_mutations'
               AND table_name IN (
                   'invalid_source_view',
                   'invalid_derived_view',
                   'invalid_union_view',
                   'invalid_scalar_view',
                   'invalid_case_view',
                   'invalid_virtual_view',
                   'invalid_mysql_view',
                   'invalid_dangling_view',
                   'invalid_column_view',
                   'invalid_table_expr'
               )",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(invalid_view_count, 0, "invalid view source was persisted");

    let view_payload: i64 = c
        .query_first("SELECT payload FROM victim_view WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        view_payload, 10,
        "rejected DROP VIEW must preserve the view"
    );
    let materialized_id: i64 = c
        .query_first("SELECT id FROM victim_mv")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        materialized_id, 1,
        "rejected materialized-view commands must preserve the view"
    );
    let auto_refresh_indexes: Vec<String> = c
        .query("SHOW INDEX FROM auto_refresh_mv")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(auto_refresh_indexes
        .iter()
        .any(|name| name == "refresh_marker"));

    let cte_value: i64 = c
        .query_first(
            "WITH cte_refresh_mv AS (SELECT 99 AS id)
             SELECT id FROM cte_refresh_mv",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cte_value, 99);
    let cte_refresh_indexes: Vec<String> = c
        .query("SHOW INDEX FROM cte_refresh_mv")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(cte_refresh_indexes
        .iter()
        .any(|name| name == "cte_refresh_marker"));

    for sql in [
        "INSERT INTO def.tenant_mutations.victim VALUES (2, 20)",
        "UPDATE def.tenant_mutations.victim SET payload = 99",
        "DELETE FROM def.tenant_mutations.victim",
        "CREATE TABLE def.tenant_mutations.created_wrong (id INT)",
        "ALTER TABLE def.tenant_mutations.victim ADD COLUMN corrupted INT",
        "TRUNCATE TABLE def.tenant_mutations.victim",
        "DROP TABLE def.tenant_mutations.victim",
        "CREATE VIEW invalid_source_view
             AS SELECT id FROM def.tenant_mutations.victim",
        "SHOW INDEX FROM def.tenant_mutations.victim",
        "SHOW TABLES FROM def.tenant_mutations",
        "SHOW TABLE STATUS FROM def.tenant_mutations",
        "SHOW INDEX FROM victim FROM def.tenant_mutations",
        "CREATE FULLTEXT INDEX wrong_ft
             ON def.tenant_mutations.victim (payload)",
        "CREATE MATERIALIZED VIEW def.tenant_mutations.mv_wrong
             AS SELECT id FROM victim",
        "REFRESH MATERIALIZED VIEW def.tenant_mutations.victim_mv",
        "DROP MATERIALIZED VIEW def.tenant_mutations.victim_mv",
        "SELECT * FROM def.tenant_mutations.auto_refresh_mv",
        "EXPLAIN SELECT id FROM def.tenant_mutations.victim",
        "CREATE TABLE def.tenant_mutations.partition_wrong (id INT PRIMARY KEY)
             PARTITION BY RANGE (id) (
                 PARTITION p0 VALUES LESS THAN (10),
                 PARTITION pmax VALUES LESS THAN (MAXVALUE)
             )",
        "ALTER TABLE def.tenant_mutations.partition_target TRUNCATE PARTITION p0",
    ] {
        let error = match c.query_drop(sql).await {
            Err(error) => error,
            Ok(()) => panic!("{sql}: expected MySQL error 1064"),
        };
        assert!(
            matches!(error, mysql_async::Error::Server(ref error) if error.code == 1064),
            "{sql}: expected MySQL error 1064, got {error:?}"
        );
    }

    let auto_refresh_indexes: Vec<String> = c
        .query("SHOW INDEX FROM auto_refresh_mv")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(auto_refresh_indexes
        .iter()
        .any(|name| name == "refresh_marker"));

    let case_error = c
        .query_drop("SHOW TABLE STATUS FROM TENANT_MUTATIONS")
        .await
        .unwrap_err();
    assert!(matches!(
        case_error,
        mysql_async::Error::Server(ref error) if error.code == 1049
    ));

    c.query_drop("SHOW TABLES FROM tenant_mutations")
        .await
        .unwrap();
    c.query_drop("SHOW TABLE STATUS FROM tenant_mutations")
        .await
        .unwrap();
    let status_names: Vec<String> = c
        .query("SHOW TABLE STATUS FROM tenant_mutations LIKE 'victim'")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Name").unwrap())
        .collect();
    assert_eq!(status_names, ["victim"]);
    c.query_drop("EXPLAIN SELECT id FROM tenant_mutations.victim")
        .await
        .unwrap();
    c.query_drop(
        "CREATE VIEW valid_cte_view AS
         WITH source AS (SELECT id FROM tenant_mutations.victim)
         SELECT id FROM source",
    )
    .await
    .unwrap();
    c.query_drop(
        "CREATE VIEW valid_system_view AS
         SELECT table_name FROM information_schema.tables
         WHERE table_schema = 'tenant_mutations'",
    )
    .await
    .unwrap();
    c.query_drop("DROP VIEW valid_cte_view, valid_system_view")
        .await
        .unwrap();

    c.query_drop("CREATE TABLE nested_refresh_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO nested_refresh_source VALUES (1)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE MATERIALIZED VIEW nested_refresh_mv AS \
         SELECT id FROM nested_refresh_source",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO nested_refresh_source VALUES (2)")
        .await
        .unwrap();
    let derived_max: i64 = c
        .query_first(
            "SELECT MAX(id) FROM (
                 SELECT id FROM nested_refresh_mv
             ) AS nested",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        derived_max, 2,
        "derived-table reads must refresh nested MVs"
    );

    c.query_drop("INSERT INTO nested_refresh_source VALUES (3)")
        .await
        .unwrap();
    let set_ids: Vec<i64> = c
        .query(
            "SELECT id FROM nested_refresh_mv
             UNION ALL SELECT 0
             ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(
        set_ids,
        [0, 1, 2, 3],
        "set-operation reads must refresh MVs"
    );

    c.query_drop("INSERT INTO nested_refresh_source VALUES (4)")
        .await
        .unwrap();
    let scalar_max: i64 = c
        .query_first("SELECT (SELECT MAX(id) FROM nested_refresh_mv)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scalar_max, 4, "scalar-subquery reads must refresh MVs");

    // A valid selected-database reference may refresh the stale view.
    let auto_refresh_count: i64 = c
        .query_first("SELECT COUNT(*) FROM tenant_mutations.auto_refresh_mv")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(auto_refresh_count, 2);

    // Matching qualifiers remain valid for write and DDL targets.
    c.query_drop("INSERT INTO tenant_mutations.victim VALUES (2, 20)")
        .await
        .unwrap();
    c.query_drop("UPDATE tenant_mutations.victim SET payload = 21 WHERE id = 2")
        .await
        .unwrap();
    c.query_drop("DELETE FROM tenant_mutations.victim WHERE id = 2")
        .await
        .unwrap();
    c.query_drop("ALTER TABLE tenant_mutations.victim ADD COLUMN added INT")
        .await
        .unwrap();

    c.query_drop("CREATE INDEX payload_idx ON tenant_mutations.victim (payload)")
        .await
        .unwrap();
    c.query_drop("SHOW INDEX FROM tenant_mutations.victim")
        .await
        .unwrap();
    c.query_drop("SHOW INDEX FROM victim FROM tenant_mutations")
        .await
        .unwrap();
    c.query_drop(
        "ALTER TABLE tenant_mutations.victim
         RENAME INDEX base_idx TO renamed_idx",
    )
    .await
    .unwrap();
    c.query_drop("DROP INDEX renamed_idx ON tenant_mutations.victim")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE tenant_mutations.rename_source (id INT)")
        .await
        .unwrap();
    c.query_drop(
        "RENAME TABLE tenant_mutations.rename_source
         TO tenant_mutations.rename_target",
    )
    .await
    .unwrap();
    c.query_drop("DROP TABLE tenant_mutations.rename_target")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE tenant_mutations.ft_target (body TEXT)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE FULLTEXT INDEX body_ft
         ON tenant_mutations.ft_target (body)",
    )
    .await
    .unwrap();
    c.query_drop("DROP TABLE tenant_mutations.ft_target")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE tenant_mutations.qualified_copy
         LIKE tenant_mutations.victim",
    )
    .await
    .unwrap();
    c.query_drop("TRUNCATE TABLE tenant_mutations.qualified_copy")
        .await
        .unwrap();
    c.query_drop("DROP TABLE tenant_mutations.qualified_copy")
        .await
        .unwrap();
    c.query_drop(
        "CREATE VIEW tenant_mutations.qualified_view AS
         SELECT id FROM tenant_mutations.victim",
    )
    .await
    .unwrap();
    c.query_drop("DROP VIEW tenant_mutations.qualified_view")
        .await
        .unwrap();
    c.query_drop(
        "CREATE MATERIALIZED VIEW tenant_mutations.qualified_mv AS SELECT id \
         FROM tenant_mutations.victim",
    )
    .await
    .unwrap();
    let materialized_id: i64 = c
        .query_first("SELECT id FROM tenant_mutations.qualified_mv")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(materialized_id, 1);
    c.query_drop("REFRESH MATERIALIZED VIEW tenant_mutations.qualified_mv")
        .await
        .unwrap();
    c.query_drop("DROP MATERIALIZED VIEW tenant_mutations.qualified_mv")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE tenant_mutations.qualified_partition (id INT PRIMARY KEY)
         PARTITION BY RANGE (id) (
             PARTITION p0 VALUES LESS THAN (10),
             PARTITION pmax VALUES LESS THAN (MAXVALUE)
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO tenant_mutations.qualified_partition VALUES (1), (20)")
        .await
        .unwrap();
    c.query_drop(
        "ALTER TABLE tenant_mutations.qualified_partition
         TRUNCATE PARTITION p0",
    )
    .await
    .unwrap();
    let partition_ids: Vec<i64> = c
        .query("SELECT id FROM tenant_mutations.qualified_partition ORDER BY id")
        .await
        .unwrap();
    assert_eq!(partition_ids, [20]);
    c.query_drop("DROP TABLE tenant_mutations.qualified_partition")
        .await
        .unwrap();

    let load_sql = format!(
        "LOAD DATA INFILE '{}' INTO TABLE tenant_mutations.load_target",
        load_path.display()
    );
    c.query_drop(load_sql).await.unwrap();
    let loaded: Vec<(i64, i64)> = c
        .query("SELECT id, payload FROM load_target ORDER BY id")
        .await
        .unwrap();
    assert_eq!(loaded, [(7, 70)]);
    std::fs::remove_file(&load_path).unwrap();

    let rows: Vec<(i64, i64)> = c
        .query("SELECT id, payload FROM victim ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, [(1, 10)]);
}

#[tokio::test]
async fn rejected_multi_table_lock_does_not_retain_earlier_locks() {
    let srv = TestServer::start().await;
    let mut owner = srv.conn_to_database("lock_atomicity").await;
    let mut peer = srv.conn_to_database("lock_atomicity").await;

    owner
        .query_drop("CREATE TABLE local_lock (id INT PRIMARY KEY)")
        .await
        .unwrap();

    let error = owner
        .query_drop("LOCK TABLES local_lock WRITE, missing_database.local_lock WRITE")
        .await
        .unwrap_err();
    assert!(
        matches!(error, mysql_async::Error::Server(error) if error.code == 1049),
        "the invalid database must reject the whole lock statement"
    );

    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        peer.query_drop("INSERT INTO local_lock VALUES (1)"),
    )
    .await
    .expect("the rejected statement must not leave local_lock locked")
    .unwrap();
}

/// Collation as MySQL 8.4 applies it. `COLLATE` in an expression and the
/// `BINARY` operator were refused (1235, or 1064 for `BINARY w.s`); a binary
/// string never equalled a text one, so `CAST(s AS BINARY) = 'cafe'` matched
/// nothing; `LIKE`, `IN` and `COUNT(DISTINCT)` on a `utf8mb4_bin` column
/// ignored case; `LIKE` on the default collation did not fold accents; and
/// `MAX(UPPER(s))` ended the connection. Each answer is MySQL's.
#[tokio::test]
async fn collation_in_expressions_follows_mysql() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE w (id INT PRIMARY KEY, s VARCHAR(20), KEY ks (s))",
        "INSERT INTO w VALUES (1,'café'),(2,'cafe'),(3,'CAFE'),(4,'æble'),(5,'aeble')",
        "CREATE TABLE wb (id INT PRIMARY KEY, s VARCHAR(20) COLLATE utf8mb4_bin)",
        "INSERT INTO wb VALUES (1,'café'),(2,'cafe'),(3,'CAFE'),(4,'Cafe')",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let ids = |rows: Vec<i64>| {
        rows.iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    for (sql, want) in [
        (
            "SELECT id FROM w WHERE s COLLATE utf8mb4_bin = 'cafe' ORDER BY id",
            "2",
        ),
        (
            "SELECT id FROM w WHERE s = 'cafe' COLLATE utf8mb4_bin ORDER BY id",
            "2",
        ),
        (
            "SELECT id FROM w WHERE s > 'cafe' COLLATE utf8mb4_bin ORDER BY id",
            "1,4",
        ),
        (
            "SELECT id FROM w WHERE s IN ('cafe' COLLATE utf8mb4_bin) ORDER BY id",
            "2",
        ),
        (
            "SELECT id FROM w WHERE s COLLATE utf8mb4_bin LIKE 'caf%' ORDER BY id",
            "1,2",
        ),
        ("SELECT id FROM w WHERE BINARY s = 'cafe' ORDER BY id", "2"),
        (
            "SELECT id FROM w WHERE BINARY w.s = 'cafe' ORDER BY id",
            "2",
        ),
        (
            "SELECT id FROM w WHERE BINARY UPPER(s) = 'CAFE' ORDER BY id",
            "2,3",
        ),
        ("SELECT id FROM w WHERE s = BINARY 'cafe' ORDER BY id", "2"),
        (
            "SELECT id FROM w WHERE CAST(s AS BINARY) = 'cafe' ORDER BY id",
            "2",
        ),
        ("SELECT id FROM w WHERE s LIKE 'CAF_' ORDER BY id", "1,2,3"),
        (
            "SELECT id FROM w ORDER BY s COLLATE utf8mb4_bin, id",
            "3,5,2,1,4",
        ),
        (
            "SELECT id FROM wb WHERE s COLLATE utf8mb4_0900_ai_ci = 'cafe' ORDER BY id",
            "1,2,3,4",
        ),
        ("SELECT id FROM wb WHERE s LIKE 'caf%' ORDER BY id", "1,2"),
        (
            "SELECT id FROM wb WHERE s IN ('cafe', 'x') ORDER BY id",
            "2",
        ),
        (
            "SELECT id FROM wb WHERE s NOT IN ('cafe') ORDER BY id",
            "1,3,4",
        ),
    ] {
        let rows: Vec<i64> = c.query(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!(ids(rows), want, "{sql}");
    }
    for (sql, want) in [
        ("SELECT COUNT(DISTINCT s) FROM wb", 4),
        ("SELECT COUNT(DISTINCT s COLLATE utf8mb4_bin) FROM w", 5),
        (
            "SELECT COUNT(*) FROM (SELECT DISTINCT s COLLATE utf8mb4_bin AS k FROM w) d",
            5,
        ),
        (
            "SELECT COUNT(*) FROM (SELECT s COLLATE utf8mb4_bin AS k FROM w GROUP BY k) g",
            5,
        ),
        ("SELECT CAST('a' AS BINARY) = 'a'", 1),
        ("SELECT BINARY 'a' = 'A'", 0),
    ] {
        let n: Option<i64> = c
            .query_first(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!(n, Some(want), "{sql}");
    }
    let max: Option<String> = c.query_first("SELECT MAX(UPPER(s)) FROM w").await.unwrap();
    assert_eq!(max.as_deref(), Some("CAFÉ"));
    let max: Option<String> = c
        .query_first("SELECT MAX(s COLLATE utf8mb4_bin) FROM w")
        .await
        .unwrap();
    assert_eq!(max.as_deref(), Some("æble"));

    for (sql, code) in [
        ("SELECT 'a' COLLATE nosuch_ci", 1273),
        ("SELECT 'a' COLLATE latin1_bin", 1253),
        (
            "SELECT 'a' COLLATE utf8mb4_bin = 'a' COLLATE utf8mb4_0900_ai_ci",
            1267,
        ),
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(ref e) if e.code == code),
            "{sql}: {error}"
        );
    }
}

/// `LOCK TABLES` as MySQL 8.4 runs it. Another session waited only when it
/// wrote a locked table the plain way: a `SELECT` of a `WRITE`-locked table,
/// an `UPDATE` / `DELETE` with a join, the `SELECT` of an `INSERT ... SELECT`,
/// `CREATE TRIGGER`, and anything under `FLUSH TABLES WITH READ LOCK` but a
/// single-table write went straight through. A second `LOCK TABLES` kept the
/// first one's locks, so `READ` never became `WRITE`. And the session holding
/// the locks could write what it had locked `READ` and use what it had not
/// locked at all.
#[tokio::test]
async fn lock_tables_follow_mysql() {
    let srv = TestServer::start().await;
    let mut setup = srv.conn_to_database("locks").await;
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, s INT)",
        "INSERT INTO t VALUES (1, 10), (2, 20)",
        "CREATE TABLE t2 (id INT PRIMARY KEY, v INT)",
        "INSERT INTO t2 VALUES (1, 1)",
        "CREATE VIEW v AS SELECT id, s FROM t",
    ] {
        setup.query_drop(sql).await.unwrap();
    }

    // (locks taken by the holder, the other session's statement, waits?)
    let others: &[(&[&str], &str, bool)] = &[
        (&["LOCK TABLES t WRITE"], "SELECT * FROM t", true),
        (&["LOCK TABLES t WRITE"], "SELECT * FROM v", true),
        (
            &["LOCK TABLES t WRITE"],
            "SELECT (SELECT COUNT(*) FROM t)",
            true,
        ),
        (&["LOCK TABLES t READ"], "SELECT * FROM t", false),
        (
            &["LOCK TABLES t READ"],
            "UPDATE t SET s = s + 1 WHERE id = 1",
            true,
        ),
        (
            &["LOCK TABLES t READ"],
            "UPDATE t JOIN t2 ON t.id = t2.id SET t.s = t.s + 1",
            true,
        ),
        (
            &["LOCK TABLES t READ"],
            "DELETE t FROM t JOIN t2 ON t.id = t2.id WHERE t.id = 99",
            true,
        ),
        (
            &["LOCK TABLES t WRITE"],
            "INSERT INTO t2 SELECT id + 100, s FROM t",
            true,
        ),
        (
            &["LOCK TABLES t READ"],
            "CREATE TRIGGER tg BEFORE INSERT ON t FOR EACH ROW SET NEW.s = NEW.s",
            true,
        ),
        (
            &["LOCK TABLES v READ"],
            "UPDATE t SET s = s + 1 WHERE id = 1",
            true,
        ),
        (
            &["LOCK TABLES t READ", "LOCK TABLES t2 READ"],
            "UPDATE t SET s = s + 1 WHERE id = 1",
            false,
        ),
        (
            &["LOCK TABLES t READ", "LOCK TABLES t WRITE"],
            "SELECT * FROM t",
            true,
        ),
        (
            &["FLUSH TABLES WITH READ LOCK"],
            "UPDATE t JOIN t2 ON t.id = t2.id SET t.s = t.s + 1",
            true,
        ),
        (&["FLUSH TABLES WITH READ LOCK"], "SELECT * FROM t", false),
    ];
    for (locks, sql, waits) in others {
        let mut holder = srv.conn_to_database("locks").await;
        let mut other = srv.conn_to_database("locks").await;
        for lock in *locks {
            holder.query_drop(*lock).await.unwrap();
        }
        let statement = sql.to_string();
        let mut run = tokio::spawn(async move {
            let result = other.query_drop(&statement).await;
            (other, result)
        });
        let finished = tokio::time::timeout(std::time::Duration::from_millis(400), &mut run).await;
        assert_eq!(finished.is_err(), *waits, "{locks:?}, then: {sql}");
        holder.query_drop("UNLOCK TABLES").await.unwrap();
        let (_, result) = match finished {
            Ok(done) => done.unwrap(),
            Err(_) => run.await.unwrap(),
        };
        result.unwrap_or_else(|e| panic!("{locks:?}: {e}"));
        setup.query_drop("DROP TRIGGER IF EXISTS tg").await.unwrap();
        setup
            .query_drop("DELETE FROM t2 WHERE id >= 100")
            .await
            .unwrap();
    }

    // The session holding the locks.
    let code = |e: mysql_async::Error| match e {
        mysql_async::Error::Server(e) => e.code,
        other => panic!("{other}"),
    };
    let mut c = srv.conn_to_database("locks").await;
    c.query_drop("LOCK TABLES t READ").await.unwrap();
    let wrote = c
        .query_drop("INSERT INTO t VALUES (9, 9)")
        .await
        .unwrap_err();
    assert_eq!(code(wrote), 1099, "a READ-locked table is not written");
    let unlocked = c.query_drop("SELECT * FROM t2").await.unwrap_err();
    assert_eq!(code(unlocked), 1100, "a table not locked is not read");
    let view = c.query_drop("SELECT * FROM v").await.unwrap_err();
    assert_eq!(code(view), 1100, "nor a view over a locked table");
    c.query_drop("WITH x AS (SELECT * FROM t) SELECT * FROM x")
        .await
        .unwrap();
    c.query_drop("SELECT COUNT(*) FROM information_schema.TABLES")
        .await
        .unwrap();

    c.query_drop("LOCK TABLES t WRITE, t2 READ").await.unwrap();
    c.query_drop("UPDATE t JOIN t2 ON t.id = t2.id SET t.s = t2.v")
        .await
        .unwrap();
    let joined = c
        .query_drop("UPDATE t JOIN t2 ON t.id = t2.id SET t2.v = 1")
        .await
        .unwrap_err();
    assert_eq!(
        code(joined),
        1099,
        "the joined table locked READ is not written"
    );

    c.query_drop("LOCK TABLES v READ").await.unwrap();
    c.query_drop("SELECT * FROM t").await.unwrap();

    let twice = c
        .query_drop("LOCK TABLES t READ, t WRITE")
        .await
        .unwrap_err();
    assert_eq!(code(twice), 1066);
    let missing = c
        .query_drop("LOCK TABLES t READ, nosuch READ")
        .await
        .unwrap_err();
    assert_eq!(code(missing), 1146);
    c.query_drop("INSERT INTO t2 VALUES (5, 5)").await.unwrap();

    c.query_drop("FLUSH TABLES WITH READ LOCK").await.unwrap();
    c.query_drop("SELECT * FROM t").await.unwrap();
    let read_lock = c.query_drop("UPDATE t SET s = 0").await.unwrap_err();
    assert_eq!(code(read_lock), 1223);
    c.query_drop("UNLOCK TABLES").await.unwrap();
}

#[tokio::test]
async fn qualifier_preflight_review_regressions() {
    let srv = TestServer::start().await;
    let mut c = srv.conn_to_database("review_tenant").await;

    c.query_drop("CREATE TABLE checkpoint_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO checkpoint_source VALUES (1)")
        .await
        .unwrap();
    c.query_drop("CREATE MATERIALIZED VIEW checkpoint_mv AS SELECT id FROM checkpoint_source")
        .await
        .unwrap();
    c.query_drop("CREATE INDEX checkpoint_marker ON checkpoint_mv (id)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO checkpoint_source VALUES (2)")
        .await
        .unwrap();
    let error = c
        .query_drop("SELECT no_such_function(id) FROM checkpoint_mv")
        .await
        .unwrap_err();
    assert!(matches!(error, mysql_async::Error::Server(_)));
    let indexes: Vec<String> = c
        .query("SHOW INDEX FROM checkpoint_mv")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Key_name").unwrap())
        .collect();
    assert!(
        indexes.iter().any(|name| name == "checkpoint_marker"),
        "a failed consuming query must roll its materialized-view refresh back"
    );
    c.query_drop("CREATE TABLE checkpoint_user_write (id INT PRIMARY KEY, value INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO checkpoint_user_write VALUES (1, 10)")
        .await
        .unwrap();
    c.query_drop("START TRANSACTION").await.unwrap();
    c.query_drop("SAVEPOINT __elyra_auto_refresh_0")
        .await
        .unwrap();
    c.query_drop("UPDATE checkpoint_user_write SET value = 20 WHERE id = 1")
        .await
        .unwrap();
    let refreshed: i64 = c
        .query_first("SELECT COUNT(*) FROM checkpoint_mv")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refreshed, 2);
    c.query_drop("ROLLBACK TO SAVEPOINT __elyra_auto_refresh_0")
        .await
        .unwrap();
    let value: i64 = c
        .query_first("SELECT value FROM checkpoint_user_write WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, 10, "internal refresh must preserve user savepoints");
    c.query_drop("ROLLBACK").await.unwrap();

    for (source, view) in [("case_source_a", "CaseMV"), ("case_source_b", "casemv")] {
        c.query_drop(format!("CREATE TABLE {source} (id INT PRIMARY KEY)"))
            .await
            .unwrap();
        c.query_drop(format!("INSERT INTO {source} VALUES (1)"))
            .await
            .unwrap();
        c.query_drop(format!(
            "CREATE MATERIALIZED VIEW `{view}` AS SELECT id FROM {source}"
        ))
        .await
        .unwrap();
        c.query_drop(format!("INSERT INTO {source} VALUES (2)"))
            .await
            .unwrap();
    }
    let case_counts: (i64, i64) = c
        .query_first(
            "SELECT (SELECT COUNT(*) FROM `CaseMV`),
                    (SELECT COUNT(*) FROM `casemv`)",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(case_counts, (2, 2));

    c.query_drop("CREATE TABLE set_dep_a (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE set_dep_b (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO set_dep_a VALUES (1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO set_dep_b VALUES (10)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE MATERIALIZED VIEW set_dep_mv AS SELECT id FROM set_dep_a
         UNION ALL SELECT id FROM set_dep_b",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO set_dep_a VALUES (2)")
        .await
        .unwrap();
    let set_count: i64 = c
        .query_first("SELECT COUNT(*) FROM set_dep_mv")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(set_count, 3);

    c.query_drop("CREATE TABLE chain_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO chain_source VALUES (1)")
        .await
        .unwrap();
    c.query_drop("CREATE MATERIALIZED VIEW chain_inner AS SELECT id FROM chain_source")
        .await
        .unwrap();
    c.query_drop("CREATE MATERIALIZED VIEW chain_outer AS SELECT id FROM chain_inner")
        .await
        .unwrap();
    c.query_drop("INSERT INTO chain_source VALUES (2)")
        .await
        .unwrap();
    let chain_max: i64 = c
        .query_first("SELECT MAX(id) FROM chain_outer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(chain_max, 2);

    c.query_drop("CREATE TABLE recursive_mv_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO recursive_mv_source VALUES (1)")
        .await
        .unwrap();
    c.query_drop("CREATE MATERIALIZED VIEW recursive_mv AS SELECT id FROM recursive_mv_source")
        .await
        .unwrap();
    c.query_drop("INSERT INTO recursive_mv_source VALUES (2)")
        .await
        .unwrap();
    let recursive_rows: Vec<i64> = c
        .query(
            "WITH RECURSIVE seq(n) AS (
                 SELECT id FROM recursive_mv WHERE id = 1
                 UNION ALL
                 SELECT n + 1 FROM seq WHERE n < 2
             )
             SELECT n FROM seq ORDER BY n",
        )
        .await
        .unwrap();
    assert_eq!(recursive_rows, [1, 2]);

    c.query_drop("CREATE MATERIALIZED VIEW collision_mv AS SELECT id FROM chain_source")
        .await
        .unwrap();
    c.query_drop("CREATE VIEW collision_shadow AS SELECT id FROM collision_mv")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE collision_shadow (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO chain_source VALUES (3)")
        .await
        .unwrap();
    let collision_max: i64 = c
        .query_first("SELECT MAX(id) FROM collision_shadow")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        collision_max, 3,
        "validation must follow view expansion priority"
    );

    c.query_drop("CREATE TABLE view_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO view_source VALUES (1), (2)")
        .await
        .unwrap();
    c.query_drop("CREATE VIEW stored_v AS SELECT id FROM view_source")
        .await
        .unwrap();
    c.query_drop(
        "CREATE VIEW union_over_view AS
         SELECT id FROM stored_v UNION ALL SELECT id FROM view_source",
    )
    .await
    .unwrap();
    let union_view_count: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.views
             WHERE table_name = 'union_over_view'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(union_view_count, 1);
    let invalid_function = c
        .query_drop(
            "CREATE VIEW invalid_function_view AS
             SELECT no_such_function(id) AS bad FROM view_source",
        )
        .await
        .unwrap_err();
    assert!(matches!(invalid_function, mysql_async::Error::Server(_)));
    let invalid_count: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.views
             WHERE table_name = 'invalid_function_view'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(invalid_count, 0);
    for sql in [
        "CREATE VIEW invalid_where_view AS
         SELECT id FROM view_source WHERE no_such_column = 1",
        "EXPLAIN SELECT no_such_column FROM view_source",
        "EXPLAIN SELECT id FROM view_source WHERE no_such_column = 1",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(ref error)
                if error.code == 1054 && error.state == "42S22"),
            "{sql}: expected unknown-column error, got {error:?}"
        );
    }
    c.query_drop(
        "CREATE VIEW deferred_scalar_view AS
         SELECT (SELECT id FROM view_source) AS id",
    )
    .await
    .unwrap();
    let deferred_count: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.views
             WHERE table_name = 'deferred_scalar_view'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(deferred_count, 1);

    c.query_drop("CREATE TABLE `m_` (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE mx (id INT PRIMARY KEY)")
        .await
        .unwrap();
    let escaped_names: Vec<String> = c
        .query("SHOW TABLE STATUS LIKE 'm\\\\_'")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| row.get("Name").unwrap())
        .collect();
    assert_eq!(escaped_names, ["m_"]);
    for sql in [
        "SHOW TABLE STATUS LIKE 'mx' garbage",
        "SHOW TABLE STATUS LIKE 'mx' FROM review_tenant",
        "SHOW TABLE STATUS WHERE Name = 'mx'",
    ] {
        assert!(
            c.query_drop(sql).await.is_err(),
            "{sql}: expected rejection"
        );
    }

    c.query_drop("CREATE TABLE missing_database (line TEXT)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE wrong_partition (id INT PRIMARY KEY)
         PARTITION BY RANGE (id) (
             PARTITION p0 VALUES LESS THAN (10),
             PARTITION pmax VALUES LESS THAN (MAXVALUE)
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO wrong_partition VALUES (1), (20)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE trigger_schema (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE trigger_audit (id INT PRIMARY KEY)")
        .await
        .unwrap();
    for sql in [
        "CREATE TRIGGER missing_database.wrong_name
         AFTER INSERT ON trigger_schema
         FOR EACH ROW INSERT INTO trigger_audit VALUES (NEW.id)",
        "CREATE PROCEDURE missing_database.wrong_name()
         BEGIN SELECT 1; END",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(ref error) if error.code == 1049),
            "{sql}: expected 1049, got {error:?}"
        );
    }
    c.query_drop(
        "CREATE TRIGGER local_trigger AFTER INSERT ON trigger_schema
         FOR EACH ROW INSERT INTO trigger_audit VALUES (NEW.id)",
    )
    .await
    .unwrap();
    c.query_drop("CREATE PROCEDURE local_procedure() BEGIN SELECT 1; END")
        .await
        .unwrap();
    // A trigger of a missing database is 1049; a routine is 1305, as in
    // MySQL 8.4.3.
    for (sql, code) in [
        ("DROP TRIGGER missing_database.local_trigger", 1049),
        ("DROP PROCEDURE missing_database.local_procedure", 1305),
        ("CALL missing_database.local_procedure()", 1305),
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(ref error) if error.code == code),
            "{sql}: expected {code}, got {error:?}"
        );
    }
    c.query_drop("INSERT INTO trigger_schema VALUES (7)")
        .await
        .unwrap();
    let audit_id: i64 = c
        .query_first("SELECT id FROM trigger_audit")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(audit_id, 7);
    c.query_drop("CALL local_procedure()").await.unwrap();
    let load_path = std::env::temp_dir().join(format!(
        "elyrasql-review-load-{}-{}.txt",
        std::process::id(),
        srv.port
    ));
    std::fs::write(&load_path, "unsafe\n").unwrap();
    let load_sql = format!(
        "LOAD DATA INFILE '{}' INTO TABLE missing_database . load_target",
        load_path.display()
    );
    for (sql, code) in [
        (load_sql.as_str(), 1049),
        (
            "ALTER TABLE missing_database . wrong_partition TRUNCATE PARTITION p0",
            1049,
        ),
        (
            "CREATE TRIGGER wrong_target AFTER INSERT ON missing_database . trigger_schema
             FOR EACH ROW INSERT INTO trigger_audit VALUES (NEW.id)",
            1049,
        ),
        ("LOCK TABLES missing_database . trigger_schema WRITE", 1049),
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(ref error) if error.code == code),
            "{sql}: expected {code}, got {error:?}"
        );
    }
    std::fs::remove_file(load_path).unwrap();
    let partition_rows: Vec<i64> = c
        .query("SELECT id FROM wrong_partition ORDER BY id")
        .await
        .unwrap();
    assert_eq!(partition_rows, [1, 20]);

    c.query_drop(
        "CREATE TABLE review_tenant . spaced_partition (id INT PRIMARY KEY)
         PARTITION BY RANGE (id) (
             PARTITION p0 VALUES LESS THAN (10),
             PARTITION pmax VALUES LESS THAN (MAXVALUE)
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO spaced_partition VALUES (1), (20)")
        .await
        .unwrap();
    c.query_drop("ALTER TABLE review_tenant . spaced_partition TRUNCATE PARTITION p0")
        .await
        .unwrap();
    let spaced_rows: Vec<i64> = c
        .query("SELECT id FROM spaced_partition ORDER BY id")
        .await
        .unwrap();
    assert_eq!(spaced_rows, [20]);

    c.query_drop("CREATE TABLE DmlCase (id INT PRIMARY KEY, payload INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE dmlcase (id INT PRIMARY KEY, payload INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO DmlCase VALUES (1, 10)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dmlcase VALUES (1, 20)")
        .await
        .unwrap();
    let case_error = c
        .query_drop("UPDATE DmlCase SET review_tenant.dmlcase.payload = 99 WHERE id = 1")
        .await
        .unwrap_err();
    assert!(matches!(
        case_error,
        mysql_async::Error::Server(ref error) if error.code == 1054
    ));
    let payloads: (i64, i64) = (
        c.query_first("SELECT payload FROM DmlCase WHERE id = 1")
            .await
            .unwrap()
            .unwrap(),
        c.query_first("SELECT payload FROM dmlcase WHERE id = 1")
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(payloads, (10, 20));
}

#[tokio::test]
async fn static_validation_matches_supported_query_shapes() {
    let srv = TestServer::start().await;
    let mut c = srv.conn_to_database("static_validation").await;

    c.query_drop("CREATE TABLE source (id INT PRIMARY KEY, doc JSON)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO source VALUES (1, '{\"ok\": true}')")
        .await
        .unwrap();

    for (name, sql) in [
        (
            "invalid_json_arity",
            "CREATE VIEW invalid_json_arity AS
             SELECT JSON_EXTRACT(doc) AS value FROM source",
        ),
        (
            "invalid_where_aggregate",
            "CREATE VIEW invalid_where_aggregate AS
             SELECT id FROM source WHERE SUM(id) > 0",
        ),
        (
            "invalid_recursive_anchor",
            "CREATE VIEW invalid_recursive_anchor AS
             WITH RECURSIVE seq(n) AS (
                 SELECT no_such_column FROM source
                 UNION ALL
                 SELECT n + 1 FROM seq WHERE n < 2
             )
             SELECT n FROM seq",
        ),
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "{sql}: expected a server error, got {error:?}"
        );
        let persisted: i64 = c
            .exec_first(
                "SELECT COUNT(*) FROM information_schema.views WHERE table_name = ?",
                (name,),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(persisted, 0, "{name} must not be persisted");
    }
    for sql in [
        "EXPLAIN SELECT JSON_EXTRACT(doc) FROM source",
        "EXPLAIN SELECT id FROM source WHERE SUM(id) > 0",
        "EXPLAIN WITH RECURSIVE seq(n) AS (
             SELECT no_such_column FROM source
             UNION ALL
             SELECT n + 1 FROM seq WHERE n < 2
         )
         SELECT n FROM seq",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "{sql}: expected a server error, got {error:?}"
        );
    }

    c.query_drop(
        "CREATE VIEW recursive_view AS
         WITH RECURSIVE seq(n) AS (
             SELECT id FROM source
             UNION ALL
             SELECT n + 1 FROM seq WHERE n < 2
         )
         SELECT n FROM seq",
    )
    .await
    .unwrap();
    c.query_drop("EXPLAIN SELECT n FROM recursive_view")
        .await
        .unwrap();
    c.query_drop("CREATE VIEW recursive_wrapper AS SELECT n FROM recursive_view")
        .await
        .unwrap();

    c.query_drop(
        "CREATE TABLE hybrid_docs (
             id INT PRIMARY KEY,
             body TEXT,
             embedding VECTOR(2)
         )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO hybrid_docs VALUES (1, 'privacy law', '[1, 0]')")
        .await
        .unwrap();
    c.query_drop("CREATE INDEX hybrid_embedding ON hybrid_docs (embedding)")
        .await
        .unwrap();
    let hybrid =
        "SELECT id, HYBRID(body, 'privacy', embedding, '[1, 0]') AS score FROM hybrid_docs";
    let live_rows: Vec<(i64, f64)> = c.query(hybrid).await.unwrap();
    assert_eq!(live_rows.len(), 1);
    c.query_drop(format!("EXPLAIN {hybrid}")).await.unwrap();
    c.query_drop(format!("CREATE VIEW hybrid_view AS {hybrid}"))
        .await
        .unwrap();
}

#[tokio::test]
async fn static_validation_rejects_runtime_incompatible_shapes() {
    let srv = TestServer::start().await;
    let mut c = srv.conn_to_database("static_review").await;

    c.query_drop("CREATE TABLE source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO source VALUES (1), (2)")
        .await
        .unwrap();

    let aliases: Vec<i64> = c
        .query(
            "WITH c(alias_id) AS (SELECT id FROM source) SELECT alias_id FROM c ORDER BY alias_id",
        )
        .await
        .unwrap();
    assert_eq!(aliases, [1, 2]);
    c.query_drop(
        "CREATE VIEW valid_cte_alias AS
         WITH c(alias_id) AS (SELECT id FROM source) SELECT alias_id FROM c",
    )
    .await
    .unwrap();
    c.query_drop("EXPLAIN WITH c(alias_id) AS (SELECT id FROM source) SELECT alias_id FROM c")
        .await
        .unwrap();

    for sql in [
        "WITH c(a, b) AS (SELECT id FROM source) SELECT * FROM c",
        "WITH RECURSIVE c(a, b) AS (
             SELECT id FROM source WHERE id = 1
             UNION ALL SELECT a + 1 FROM c WHERE a < 2
         ) SELECT * FROM c",
        "SELECT SUM(MAX(id)) FROM source",
        "SELECT SUM(id, id) FROM source",
        "SELECT SUM(ROW_NUMBER() OVER (ORDER BY id)) FROM source",
        "SELECT YEAR() FROM source",
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(_)),
            "{sql}: expected a server error, got {error:?}"
        );
        let alive: i64 = c.query_first("SELECT 1").await.unwrap().unwrap();
        assert_eq!(alive, 1, "{sql}: the connection must survive rejection");
    }

    for (name, body) in [
        (
            "invalid_cte_width",
            "WITH c(a, b) AS (SELECT id FROM source) SELECT * FROM c",
        ),
        (
            "invalid_recursive_width",
            "WITH RECURSIVE c(a, b) AS (
                 SELECT id FROM source WHERE id = 1
                 UNION ALL SELECT a + 1 FROM c WHERE a < 2
             ) SELECT * FROM c",
        ),
        (
            "invalid_nested_aggregate",
            "SELECT SUM(MAX(id)) FROM source",
        ),
        ("invalid_aggregate_arity", "SELECT SUM(id, id) FROM source"),
        (
            "invalid_window_nesting",
            "SELECT SUM(ROW_NUMBER() OVER (ORDER BY id)) FROM source",
        ),
        ("invalid_year_arity", "SELECT YEAR() FROM source"),
        ("invalid_values", "VALUES (1)"),
        (
            "invalid_union_values",
            "SELECT id FROM source UNION ALL VALUES (3)",
        ),
    ] {
        let create = format!("CREATE VIEW {name} AS {body}");
        assert!(c.query_drop(&create).await.is_err(), "{create}");
        let explain = format!("EXPLAIN {body}");
        assert!(c.query_drop(&explain).await.is_err(), "{explain}");
        let persisted: i64 = c
            .exec_first(
                "SELECT COUNT(*) FROM information_schema.views WHERE table_name = ?",
                (name,),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(persisted, 0, "{name} must not be persisted");
    }

    c.query_drop("CREATE TABLE outer_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE left_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE right_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    let ambiguous = "SELECT o.id FROM outer_source AS o
         WHERE EXISTS (
             SELECT 1 FROM left_source AS l JOIN right_source AS r ON l.id = r.id
             WHERE id = o.id
         )";
    assert!(c.query_drop(format!("EXPLAIN {ambiguous}")).await.is_err());
    assert!(c
        .query_drop(format!(
            "CREATE VIEW invalid_ambiguous_local AS {ambiguous}"
        ))
        .await
        .is_err());
    c.query_drop(
        "CREATE VIEW valid_qualified_local AS
         SELECT o.id FROM outer_source AS o
         WHERE EXISTS (
             SELECT 1 FROM left_source AS l JOIN right_source AS r ON l.id = r.id
             WHERE l.id = o.id
         )",
    )
    .await
    .unwrap();

    c.query_drop(
        "CREATE TABLE hybrid_docs (
             id INT PRIMARY KEY,
             body TEXT,
             embedding VECTOR(2)
         )",
    )
    .await
    .unwrap();
    let hybrid_order = "SELECT id FROM hybrid_docs
         ORDER BY HYBRID(body, 'privacy', embedding, '[1, 0]')";
    assert!(c
        .query_drop(format!("EXPLAIN {hybrid_order}"))
        .await
        .is_err());
    assert!(c
        .query_drop(format!(
            "CREATE VIEW invalid_hybrid_order AS {hybrid_order}"
        ))
        .await
        .is_err());

    for (name, body) in [
        (
            "invalid_offset_column",
            "SELECT id FROM source LIMIT 1 OFFSET no_such_column",
        ),
        (
            "invalid_offset_function",
            "SELECT id FROM source LIMIT 1 OFFSET YEAR()",
        ),
        (
            "invalid_offset_relation",
            "SELECT id FROM source LIMIT 1
             OFFSET (SELECT id FROM missing_offset_relation)",
        ),
    ] {
        let explain = format!("EXPLAIN {body}");
        assert!(c.query_drop(&explain).await.is_err(), "{explain}");
        let create = format!("CREATE VIEW {name} AS {body}");
        assert!(c.query_drop(&create).await.is_err(), "{create}");
    }
    c.query_drop("EXPLAIN SELECT id FROM source LIMIT 1 OFFSET 1")
        .await
        .unwrap();

    let sum: i64 = c
        .query_first("SELECT SUM(id) FROM source")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sum, 3);
    let year: i64 = c
        .query_first("SELECT YEAR('2024-01-02')")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(year, 2024);
    c.query_drop("EXPLAIN SELECT id FROM source UNION ALL SELECT 3")
        .await
        .unwrap();
}

#[tokio::test]
async fn static_validation_integrates_runtime_relation_semantics() {
    let srv = TestServer::start().await;
    let mut c = srv.conn_to_database("static_integration").await;

    c.query_drop("CREATE TABLE source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO source VALUES (1)").await.unwrap();
    c.query_drop("CREATE TABLE joined (id INT PRIMARY KEY, label TEXT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO joined VALUES (1, 'one')")
        .await
        .unwrap();

    for (name, body) in [
        ("wrong_column", "SELECT wrong.id FROM source"),
        ("hidden_column", "SELECT source.id FROM source AS visible"),
        ("wrong_wildcard", "SELECT wrong.* FROM source"),
        ("hidden_wildcard", "SELECT source.* FROM source AS visible"),
        (
            "invalid_using",
            "SELECT * FROM source JOIN joined USING (no_such)",
        ),
    ] {
        assert!(c.query_drop(body).await.is_err(), "runtime accepted {body}");
        assert!(
            c.query_drop(format!("EXPLAIN {body}")).await.is_err(),
            "EXPLAIN accepted {body}"
        );
        let create = format!("CREATE VIEW {name} AS {body}");
        assert!(c.query_drop(&create).await.is_err(), "{create}");
        let persisted: i64 = c
            .exec_first(
                "SELECT COUNT(*) FROM information_schema.views WHERE table_name = ?",
                (name,),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(persisted, 0, "{name} must not be persisted");
    }

    let nested_cte = "WITH base AS (SELECT id FROM source)
        SELECT nested.id FROM (
            WITH inner_cte AS (SELECT id FROM base)
            SELECT id FROM inner_cte
        ) AS nested";
    c.query_drop(format!("EXPLAIN {nested_cte}")).await.unwrap();
    c.query_drop(format!("CREATE VIEW nested_cte_view AS {nested_cte}"))
        .await
        .unwrap();
    let nested_id: i64 = c
        .query_first("SELECT id FROM nested_cte_view")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(nested_id, 1);

    let valid_using = "SELECT id, source.id AS source_id, joined.id AS joined_id
        FROM source JOIN joined USING (id)";
    c.query_drop(format!("EXPLAIN {valid_using}"))
        .await
        .unwrap();
    c.query_drop(format!("CREATE VIEW valid_using_view AS {valid_using}"))
        .await
        .unwrap();
    let joined_ids: (i64, i64, i64) = c
        .query_first("SELECT id, source_id, joined_id FROM valid_using_view")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(joined_ids, (1, 1, 1));
}

#[tokio::test]
async fn explicit_materialized_view_refresh_is_atomic() {
    let srv = TestServer::start().await;
    let mut c = srv.conn_to_database("explicit_refresh").await;

    c.query_drop("CREATE TABLE refresh_rows (id INT PRIMARY KEY, doc TEXT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE user_writes (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE MATERIALIZED VIEW atomic_mv AS SELECT id
         FROM refresh_rows WHERE doc REGEXP '['",
    )
    .await
    .unwrap();
    c.query_drop("CREATE INDEX refresh_marker ON atomic_mv (id)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO refresh_rows VALUES (1, 'trigger')")
        .await
        .unwrap();

    assert!(c
        .query_drop("REFRESH MATERIALIZED VIEW atomic_mv")
        .await
        .is_err());
    let marker_count: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM information_schema.statistics
             WHERE table_name = 'atomic_mv' AND index_name = 'refresh_marker'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(marker_count, 1, "failed refresh must preserve indexes");

    c.query_drop("START TRANSACTION").await.unwrap();
    c.query_drop("INSERT INTO user_writes VALUES (0)")
        .await
        .unwrap();
    c.query_drop("SAVEPOINT __elyra_auto_refresh_0")
        .await
        .unwrap();
    c.query_drop("INSERT INTO user_writes VALUES (1)")
        .await
        .unwrap();
    assert!(c
        .query_drop("REFRESH MATERIALIZED VIEW atomic_mv")
        .await
        .is_err());
    c.query_drop("ROLLBACK TO SAVEPOINT __elyra_auto_refresh_0")
        .await
        .unwrap();
    let staged: i64 = c
        .query_first("SELECT COUNT(*) FROM user_writes")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(staged, 1, "the client savepoint must remain addressable");
    c.query_drop("ROLLBACK").await.unwrap();

    c.query_drop("DELETE FROM refresh_rows WHERE id = 1")
        .await
        .unwrap();
    c.query_drop("REFRESH MATERIALIZED VIEW atomic_mv")
        .await
        .unwrap();
    let row_count: i64 = c
        .query_first("SELECT COUNT(*) FROM atomic_mv")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row_count, 0);
}

#[tokio::test]
async fn recursive_ctes_do_not_capture_schema_qualified_relations() {
    let srv = TestServer::start().await;
    let mut c = srv.conn_to_database("recursive_tenant").await;

    c.query_drop("CREATE TABLE recursive_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO recursive_source VALUES (1)")
        .await
        .unwrap();

    // WITH RECURSIVE also permits non-recursive CTEs. A qualified relation is
    // physical even when its final component matches a CTE in the same scope.
    let id: i64 = c
        .query_first(
            "WITH RECURSIVE recursive_source AS (SELECT 99 AS id)
             SELECT id FROM recursive_tenant.recursive_source",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, 1);

    for (sql, code) in [
        (
            "WITH RECURSIVE recursive_source AS (SELECT 99 AS id)
             SELECT id FROM missing_database.recursive_source",
            1049,
        ),
        (
            "WITH RECURSIVE recursive_source AS (SELECT 99 AS id)
             SELECT id FROM def.recursive_tenant.recursive_source",
            1064,
        ),
    ] {
        let error = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(ref error) if error.code == code),
            "{sql}: expected MySQL error {code}, got {error:?}"
        );
    }

    let catalog_rows: i64 = c
        .query_first(
            "WITH RECURSIVE tables AS (SELECT 99 AS marker)
             SELECT COUNT(*) FROM information_schema.tables
             WHERE table_schema = 'recursive_tenant'
               AND table_name = 'recursive_source'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(catalog_rows, 1);

    let users: Vec<String> = c
        .query(
            "WITH RECURSIVE user AS (SELECT 'fake' AS User)
             SELECT User FROM mysql.user WHERE User = 'root'",
        )
        .await
        .unwrap();
    assert_eq!(users, ["root"]);

    // The qualified physical relation is the anchor, not another recursive
    // self-reference. Only the unqualified relation in the second arm is recursive.
    let ids: Vec<i64> = c
        .query(
            "WITH RECURSIVE recursive_source (id) AS (
                 SELECT id FROM recursive_tenant.recursive_source
                 UNION ALL
                 SELECT id + 1 FROM recursive_source WHERE id < 2
             )
             SELECT id FROM recursive_source ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(ids, [1, 2]);
}

// Foreign-key introspection joins these two virtual relations and aggregates
// composite-key columns in ordinal order. The join must stay on the virtual
// relation path rather than loading either view as a stored table.
#[tokio::test]
async fn foreign_key_introspection_reports_actions() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE introspected_parent (
            id INT,
            tenant_id INT,
            PRIMARY KEY (id, tenant_id)
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "CREATE TABLE introspected_child (
            id INT PRIMARY KEY,
            parent_id INT,
            parent_tenant_id INT,
            CONSTRAINT fk_introspected_parent
                FOREIGN KEY (parent_id, parent_tenant_id)
                REFERENCES introspected_parent (id, tenant_id)
                ON UPDATE CASCADE ON DELETE SET NULL
        )",
    )
    .await
    .unwrap();

    let rows: Vec<(String, String, String, String, String, String, String)> = c
        .exec(
            "SELECT kc.constraint_name AS `name`, \
                    GROUP_CONCAT(kc.column_name ORDER BY kc.ordinal_position) AS `columns`, \
                    kc.referenced_table_schema AS `foreign_schema`, \
                    kc.referenced_table_name AS `foreign_table`, \
                    GROUP_CONCAT(kc.referenced_column_name ORDER BY kc.ordinal_position) \
                        AS `foreign_columns`, \
                    rc.update_rule AS `on_update`, rc.delete_rule AS `on_delete` \
             FROM information_schema.key_column_usage kc \
             JOIN information_schema.referential_constraints rc \
               ON kc.constraint_schema = rc.constraint_schema \
              AND kc.constraint_name = rc.constraint_name \
             WHERE kc.table_schema = 'elyra' \
               AND kc.table_name = 'introspected_child' \
               AND kc.referenced_table_name IS NOT NULL \
             GROUP BY kc.constraint_name, kc.referenced_table_schema, \
                      kc.referenced_table_name, rc.update_rule, rc.delete_rule",
            (),
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![(
            "fk_introspected_parent".into(),
            "parent_id,parent_tenant_id".into(),
            "elyra".into(),
            "introspected_parent".into(),
            "id,tenant_id".into(),
            "CASCADE".into(),
            "SET NULL".into(),
        )]
    );

    c.query_drop("CREATE TABLE default_action_parent (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE default_action_child (
            id INT PRIMARY KEY,
            parent_id INT,
            CONSTRAINT fk_default_action
                FOREIGN KEY (parent_id) REFERENCES default_action_parent (id)
        )",
    )
    .await
    .unwrap();
    let actions: (String, String) = c
        .query_first(
            "SELECT update_rule, delete_rule \
             FROM information_schema.referential_constraints \
             WHERE constraint_name = 'fk_default_action'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actions, ("NO ACTION".into(), "NO ACTION".into()));

    let error = c
        .query_drop(
            "SELECT 1 FROM information_schema.key_column_usage kc \
             JOIN information_schema.missing_constraints mc \
               ON kc.constraint_name = mc.constraint_name LIMIT 1",
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("missing_constraints"), "{error}");
    assert!(
        !error.contains("no such table: key_column_usage"),
        "{error}"
    );
}

// Rails, Django, and Adminer query these catalog shapes directly. Keep the
// queries close to the clients so a missing information_schema field fails at
// the integration boundary rather than as a framework-specific surprise.
#[tokio::test]
async fn information_schema_client_metadata_shapes() {
    type ReferentialConstraintRow = (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    );
    type DjangoConstraintRow = (String, String, Option<String>, Option<String>, String);

    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE client_catalog_parent (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE client_catalog_child (
            id INT PRIMARY KEY,
            parent_id INT,
            label TEXT,
            quantity INT,
            CONSTRAINT uq_client_catalog_label UNIQUE (label),
            CONSTRAINT fk_client_catalog_parent
                FOREIGN KEY (parent_id) REFERENCES client_catalog_parent (id)
                ON UPDATE CASCADE ON DELETE SET NULL,
            CHECK (quantity > 0)
        )",
    )
    .await
    .unwrap();
    c.query_drop("CREATE PROCEDURE client_catalog_routine() BEGIN SELECT 1; END")
        .await
        .unwrap();

    // Rails' MySQL adapter foreign_keys() query.
    let rails_rows: Vec<(String, String, String, String, String, String)> = c
        .exec(
            "SELECT fk.constraint_name, rc.table_name, rc.referenced_table_name,
                    fk.referenced_column_name, rc.update_rule, rc.delete_rule
             FROM information_schema.referential_constraints rc
             JOIN information_schema.key_column_usage fk
               USING (constraint_schema, constraint_name)
             WHERE fk.referenced_column_name IS NOT NULL
               AND fk.table_schema = DATABASE()
               AND fk.table_name = 'client_catalog_child'
               AND rc.constraint_schema = DATABASE()
               AND rc.table_name = 'client_catalog_child'",
            (),
        )
        .await
        .unwrap();
    assert_eq!(
        rails_rows,
        vec![(
            "fk_client_catalog_parent".into(),
            "client_catalog_child".into(),
            "client_catalog_parent".into(),
            "id".into(),
            "CASCADE".into(),
            "SET NULL".into(),
        )]
    );

    let referential: ReferentialConstraintRow = c
        .query_first(
            "SELECT constraint_catalog, constraint_schema, constraint_name,
                    unique_constraint_catalog, unique_constraint_schema,
                    unique_constraint_name, match_option, update_rule,
                    delete_rule, table_name, referenced_table_name
             FROM information_schema.referential_constraints
             WHERE constraint_name = 'fk_client_catalog_parent'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        referential,
        (
            "def".into(),
            "elyra".into(),
            "fk_client_catalog_parent".into(),
            "def".into(),
            "elyra".into(),
            "PRIMARY".into(),
            "NONE".into(),
            "CASCADE".into(),
            "SET NULL".into(),
            "client_catalog_child".into(),
            "client_catalog_parent".into(),
        )
    );

    // A foreign key outlives its parent when that is dropped without foreign key
    // checks. Introspection must retain the row and report that the referenced
    // unique key is unknown.
    for sql in [
        "SET foreign_key_checks = 0",
        "DROP TABLE client_catalog_parent",
        "SET foreign_key_checks = 1",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let orphaned: (Option<String>, String, String) = c
        .query_first(
            "SELECT unique_constraint_name, table_name, referenced_table_name
             FROM information_schema.referential_constraints
             WHERE constraint_name = 'fk_client_catalog_parent'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        orphaned,
        (
            None,
            "client_catalog_child".into(),
            "client_catalog_parent".into(),
        )
    );

    // Django's MySQL backend joins KEY_COLUMN_USAGE with TABLE_CONSTRAINTS.
    let django_rows: Vec<DjangoConstraintRow> = c
        .exec(
            "SELECT kc.constraint_name, kc.column_name,
                    kc.referenced_table_name, kc.referenced_column_name,
                    tc.constraint_type
             FROM information_schema.key_column_usage AS kc,
                  information_schema.table_constraints AS tc
             WHERE kc.table_schema = DATABASE()
               AND (kc.referenced_table_schema = DATABASE()
                    OR kc.referenced_table_schema IS NULL)
               AND tc.table_schema = kc.table_schema
               AND tc.constraint_name = kc.constraint_name
               AND tc.constraint_type != 'CHECK'
               AND kc.table_name = 'client_catalog_child'
             ORDER BY kc.ordinal_position",
            (),
        )
        .await
        .unwrap();
    assert!(django_rows.contains(&(
        "PRIMARY".into(),
        "id".into(),
        None,
        None,
        "PRIMARY KEY".into(),
    )));
    assert!(django_rows.contains(&(
        "uq_client_catalog_label".into(),
        "label".into(),
        None,
        None,
        "UNIQUE".into(),
    )));
    assert!(django_rows.contains(&(
        "fk_client_catalog_parent".into(),
        "parent_id".into(),
        Some("client_catalog_parent".into()),
        Some("id".into()),
        "FOREIGN KEY".into(),
    )));

    // Django's check_constraints() query.
    let django_checks: Vec<(String, String)> = c
        .exec(
            "SELECT cc.constraint_name, cc.check_clause
             FROM information_schema.check_constraints AS cc,
                  information_schema.table_constraints AS tc
             WHERE cc.constraint_schema = DATABASE()
               AND tc.table_schema = cc.constraint_schema
               AND cc.constraint_name = tc.constraint_name
               AND tc.constraint_type = 'CHECK'
               AND tc.table_name = 'client_catalog_child'",
            (),
        )
        .await
        .unwrap();
    assert!(django_checks
        .iter()
        .any(|(_, clause)| clause == "(`quantity` > 0)"));

    // Adminer's fields() query consumes the complete COLUMNS result shape.
    let mut adminer_columns = c
        .query_iter(
            "SELECT * FROM information_schema.columns
             WHERE table_schema = DATABASE()
               AND table_name = 'client_catalog_child'
             ORDER BY ordinal_position",
        )
        .await
        .unwrap();
    assert!(adminer_columns
        .columns_ref()
        .iter()
        .any(|column| column.name_str().eq_ignore_ascii_case("PRIVILEGES")));
    let adminer_rows: Vec<mysql_async::Row> = adminer_columns.collect().await.unwrap();
    let privileges = adminer_rows
        .iter()
        .find(|row| row.get::<String, _>("COLUMN_NAME").as_deref() == Some("label"))
        .and_then(|row| row.get::<String, _>("PRIVILEGES"));
    assert_eq!(
        privileges.as_deref(),
        Some("select,insert,update,references")
    );

    // Adminer lists routines with DTD_IDENTIFIER. Procedures have no return
    // type, so the value is the empty type identifier rather than an error.
    let routines: Vec<(String, String, String, Option<String>)> = c
        .query(
            "SELECT specific_name, routine_name, routine_type, dtd_identifier
             FROM information_schema.routines WHERE routine_schema = DATABASE()",
        )
        .await
        .unwrap();
    assert_eq!(
        routines,
        vec![(
            "client_catalog_routine".into(),
            "client_catalog_routine".into(),
            "PROCEDURE".into(),
            // MySQL's NULL for a procedure, which returns nothing.
            None,
        )]
    );

    // Capability probes need information_schema to describe its own views.
    let catalog_tables: Vec<String> = c
        .query(
            "SELECT table_name FROM information_schema.tables
             WHERE table_schema = 'information_schema'
               AND table_name IN (
                   'REFERENTIAL_CONSTRAINTS', 'TABLE_CONSTRAINTS',
                   'CHECK_CONSTRAINTS', 'ROUTINES'
               )",
        )
        .await
        .unwrap();
    assert_eq!(catalog_tables.len(), 4, "{catalog_tables:?}");

    let catalog_columns: Vec<(String, String)> = c
        .query(
            "SELECT table_name, column_name FROM information_schema.columns
             WHERE table_schema = 'information_schema'
               AND (
                   (table_name = 'REFERENTIAL_CONSTRAINTS'
                    AND column_name IN ('TABLE_NAME', 'REFERENCED_TABLE_NAME'))
                   OR (table_name = 'COLUMNS' AND column_name = 'PRIVILEGES')
                   OR (table_name = 'ROUTINES' AND column_name = 'DTD_IDENTIFIER')
               )",
        )
        .await
        .unwrap();
    assert_eq!(catalog_columns.len(), 4, "{catalog_columns:?}");
}

#[tokio::test]
async fn authentication_native_password() {
    let srv = TestServer::start_with_auth("root", "s3cret").await;

    // correct credentials connect and query
    let mut c = srv.conn_as("root", "s3cret").await;
    let one: i64 = c.query_first("SELECT 1").await.unwrap().unwrap();
    assert_eq!(one, 1);
    drop(c);

    // wrong password is rejected
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(srv.port)
        .user(Some("root"))
        .pass(Some("wrong"))
        .prefer_socket(false);
    let res = mysql_async::Conn::new(opts).await;
    assert!(res.is_err(), "expected auth failure for wrong password");
}

/// Aggregation invariants over pseudo-random data (deterministic seed):
/// GROUP BY results match a Rust-computed reference, and are independent of the
/// row insertion order. Guards the aggregation paths (streaming, columnar,
/// spilling) against order-dependence and arithmetic drift. [ESQL-7]
#[tokio::test]
async fn aggregation_invariants_random() {
    use std::collections::BTreeMap;

    // Deterministic LCG so failures reproduce.
    let mut seed: u64 = 0x1234_5678_9abc_def0;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as i64
    };

    // Generate rows: (id, g in 0..20, v in 0..1000).
    let n = 3000;
    let mut rows: Vec<(i64, i64, i64)> = (0..n)
        .map(|i| (i, next().rem_euclid(20), next().rem_euclid(1000)))
        .collect();

    // Reference aggregation in Rust.
    let mut ref_cnt: BTreeMap<i64, i64> = BTreeMap::new();
    let mut ref_sum: BTreeMap<i64, i64> = BTreeMap::new();
    let mut ref_min: BTreeMap<i64, i64> = BTreeMap::new();
    let mut ref_max: BTreeMap<i64, i64> = BTreeMap::new();
    for &(_, g, v) in &rows {
        *ref_cnt.entry(g).or_insert(0) += 1;
        *ref_sum.entry(g).or_insert(0) += v;
        let e = ref_min.entry(g).or_insert(v);
        *e = (*e).min(v);
        let e = ref_max.entry(g).or_insert(v);
        *e = (*e).max(v);
    }
    let expected: Vec<(i64, i64, i64, i64, i64)> = ref_cnt
        .keys()
        .map(|&g| (g, ref_cnt[&g], ref_sum[&g], ref_min[&g], ref_max[&g]))
        .collect();

    // Run the same aggregation with two different insertion orders; both must
    // equal the reference (order-independence).
    for pass in 0..2 {
        if pass == 1 {
            // reverse the insertion order
            rows.reverse();
        }
        let srv = TestServer::start().await;
        let mut c = srv.conn().await;
        c.query_drop("CREATE TABLE m (id INT PRIMARY KEY, g INT, v INT)")
            .await
            .unwrap();
        for chunk in rows.chunks(500) {
            let vals: Vec<String> = chunk
                .iter()
                .map(|(id, g, v)| format!("({id},{g},{v})"))
                .collect();
            c.query_drop(format!(
                "INSERT INTO m (id, g, v) VALUES {}",
                vals.join(",")
            ))
            .await
            .unwrap();
        }
        let mut got: Vec<(i64, i64, i64, i64, i64)> = c
            .query("SELECT g, COUNT(*), SUM(v), MIN(v), MAX(v) FROM m GROUP BY g")
            .await
            .unwrap();
        got.sort();
        assert_eq!(got, expected, "aggregation mismatch on pass {pass}");
    }
}

/// ORDER BY produces a total order consistent with a Rust sort, over
/// pseudo-random data with ties. [ESQL-7]
#[tokio::test]
async fn order_by_total_order_random() {
    let mut seed: u64 = 0xdead_beef_0bad_f00d;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as i64
    };
    let n = 1500;
    let data: Vec<(i64, i64)> = (0..n).map(|i| (i, next().rem_euclid(50))).collect();

    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE o (id INT PRIMARY KEY, k INT)")
        .await
        .unwrap();
    for chunk in data.chunks(500) {
        let vals: Vec<String> = chunk.iter().map(|(id, k)| format!("({id},{k})")).collect();
        c.query_drop(format!("INSERT INTO o (id, k) VALUES {}", vals.join(",")))
            .await
            .unwrap();
    }

    // ORDER BY k ASC, id ASC is a total order; compare to a Rust sort.
    let got: Vec<(i64, i64)> = c
        .query("SELECT id, k FROM o ORDER BY k ASC, id ASC")
        .await
        .unwrap();
    let mut expected = data.clone();
    expected.sort_by_key(|(id, k)| (*k, *id));
    assert_eq!(got, expected);
}

// Regression: a deeply-nested flat expression must NOT crash the server. Before
// the fix, a left-deep `1+1+1...` (or `WHERE id=1 OR id=1 OR ...`) chain overflowed
// the worker stack and aborted the whole process (all clients dropped). Now it is
// rejected as a normal SQL error and the server keeps serving.
#[tokio::test]
async fn deep_expression_does_not_crash_server() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t VALUES (1)").await.unwrap();

    // Arithmetic chain: expect an error, not a dropped connection.
    let arith = format!("SELECT 1{}", "+1".repeat(40000));
    assert!(
        c.query_drop(&arith).await.is_err(),
        "deep chain should be rejected, not accepted"
    );

    // Every deep-AST shape must be rejected, not crash: boolean chain, JSON arrow
    // chain, and a token-balanced subscript chain (each on a fresh connection,
    // since a prior error may poison the current one — the point is the *server*
    // stays alive).
    for payload in [
        format!("SELECT * FROM t WHERE {}", vec!["id=1"; 40000].join(" OR ")),
        format!("SELECT '{{}}' {}", "-> '$' ".repeat(40000)),
        format!("SELECT id{} FROM t", "[0]".repeat(40000)),
    ] {
        let mut cn = srv.conn().await;
        assert!(cn.query_drop(&payload).await.is_err());
    }

    // Definitive proof the server survived both: a normal query on a new
    // connection still works.
    let mut c3 = srv.conn().await;
    let n: i64 = c3
        .query_first("SELECT COUNT(*) FROM t")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 1);

    // And a legitimately large (but shallow) query is unaffected.
    let in_list = format!(
        "SELECT id FROM t WHERE id IN ({})",
        (0..6000)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    let got: Vec<i64> = c3.query(&in_list).await.unwrap();
    assert_eq!(got, vec![1]);
}

// Regression for #15: integer arithmetic must not silently saturate/wrap, `% 0`
// must be NULL, and DOUBLE overflow must be 1690 (MySQL semantics), instead of
// returning silently-wrong values.
#[tokio::test]
async fn integer_overflow_and_division_semantics() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // Signed 64-bit overflow raises an out-of-range error (not saturate/wrap).
    for sql in [
        "SELECT 9223372036854775807 + 1",
        "SELECT 9223372036854775807 * 9223372036854775807",
        "SELECT 9223372036854775807 - (-1)",
        "SELECT -(-9223372036854775808)",
    ] {
        assert!(
            c.query_drop(sql).await.is_err(),
            "expected out-of-range error for `{sql}`"
        );
    }

    // Modulo/division by zero is NULL (the row exists, the value is NULL).
    for sql in ["SELECT 1 % 0", "SELECT MOD(1, 0)", "SELECT 1 / 0"] {
        let v: Option<Option<i64>> = c.query_first(sql).await.unwrap();
        assert_eq!(v, Some(None), "`{sql}` should be NULL");
    }

    // DOUBLE overflow is 1690 (measured on MySQL 8.4), not NULL or +inf.
    match c.query_drop("SELECT POW(10,308) * 10").await {
        Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1690),
        other => panic!("double overflow should be 1690: {other:?}"),
    }

    // Exact large integer arithmetic (no f64 precision loss) still works.
    let n: i64 = c
        .query_first("SELECT 9223372036854775806 + 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 9223372036854775807);
    let p: i64 = c
        .query_first("SELECT 1000000000 * 1000000000")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p, 1_000_000_000_000_000_000);
    let m: i64 = c.query_first("SELECT 7 % 3").await.unwrap().unwrap();
    assert_eq!(m, 1);

    // A computed write that overflows must error, not store a saturated value.
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, v BIGINT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t VALUES (1, 9223372036854775807)")
        .await
        .unwrap();
    assert!(
        c.query_drop("UPDATE t SET v = v + 1 WHERE id = 1")
            .await
            .is_err(),
        "overflowing UPDATE must error"
    );
    let still: i64 = c
        .query_first("SELECT v FROM t WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        still, 9223372036854775807,
        "value must be unchanged after the failed UPDATE"
    );
}

// Regression for the MySQL-semantics differential audit (ESQL-15): NULL
// propagation and 3VL, math domain -> NULL, byte-length, substring(0), the added
// ISNULL/STRCMP, integer CAST rounding/unsigned-wrap, invalid-date CAST -> NULL,
// and date+interval preserving the DATE type.
#[tokio::test]
async fn mysql_semantics_matches() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // NULL arithmetic is NULL, not an error.
    let v: Option<Option<i64>> = c.query_first("SELECT NULL + 1").await.unwrap();
    assert_eq!(v, Some(None));
    // Three-valued logic: NULL AND 1 = NULL, NULL AND 0 = 0.
    let v: Option<Option<i64>> = c.query_first("SELECT NULL AND 1").await.unwrap();
    assert_eq!(v, Some(None));
    let v: i64 = c.query_first("SELECT NULL AND 0").await.unwrap().unwrap();
    assert_eq!(v, 0);
    // Math out-of-domain -> NULL, not NaN/inf.
    for sql in ["SELECT SQRT(-1)", "SELECT LN(0)", "SELECT LN(-1)"] {
        let v: Option<Option<f64>> = c.query_first(sql).await.unwrap();
        assert_eq!(v, Some(None), "{sql}");
    }
    // LENGTH is bytes; CHAR_LENGTH is characters.
    let n: i64 = c
        .query_first("SELECT LENGTH('héllo')")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 6);
    let n: i64 = c
        .query_first("SELECT CHAR_LENGTH('héllo')")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 5);
    // SUBSTRING position 0 -> empty string.
    let s: String = c
        .query_first("SELECT SUBSTRING('hello', 0)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s, "");
    // ISNULL / STRCMP.
    let n: i64 = c.query_first("SELECT ISNULL(NULL)").await.unwrap().unwrap();
    assert_eq!(n, 1);
    let n: i64 = c
        .query_first("SELECT STRCMP('a', 'b')")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, -1);
    // Integer CAST rounds (not truncates); UNSIGNED wraps.
    let n: i64 = c
        .query_first("SELECT CAST(3.7 AS SIGNED)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 4);
    let n: i64 = c
        .query_first("SELECT CAST(-3.7 AS SIGNED)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, -4);
    let u: u64 = c
        .query_first("SELECT CAST(-1 AS UNSIGNED)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(u, u64::MAX);
    let n: i64 = c
        .query_first("SELECT CAST('12abc' AS SIGNED)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 12);
    // Invalid date -> NULL (not rolled over).
    let v: Option<Option<String>> = c
        .query_first("SELECT CAST('2024-02-30' AS DATE)")
        .await
        .unwrap();
    assert_eq!(v, Some(None));
    // Adding a day/month interval to a date-shaped string yields a DATE.
    let s: String = c
        .query_first("SELECT DATE_ADD('2024-01-31', INTERVAL 1 MONTH)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s, "2024-02-29");
}

#[tokio::test]
async fn decimal_scale_reduction_rounds_half_away_from_zero() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE decimal_values (id INT PRIMARY KEY, amount DECIMAL(8,2))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO decimal_values VALUES (1, 8.876543211), (2, -8.876543211)")
        .await
        .unwrap();

    let rows: Vec<(i64, String)> = c
        .query("SELECT id, amount FROM decimal_values ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, "8.88".into()), (2, "-8.88".into())]);
}

// Regression for the second differential batch (ESQL-15): DIV integer division,
// IN-list three-valued logic, and the added BIT_COUNT/TO_DAYS/INSERT/CONV.
#[tokio::test]
async fn mysql_semantics_batch2() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // DIV truncates toward zero; DIV 0 -> NULL.
    let n: i64 = c.query_first("SELECT 7 DIV 2").await.unwrap().unwrap();
    assert_eq!(n, 3);
    let n: i64 = c.query_first("SELECT -7 DIV 2").await.unwrap().unwrap();
    assert_eq!(n, -3);
    let v: Option<Option<i64>> = c.query_first("SELECT 7 DIV 0").await.unwrap();
    assert_eq!(v, Some(None));

    // IN-list 3VL: a non-matching value with a NULL in the list -> NULL.
    let v: Option<Option<i64>> = c.query_first("SELECT 1 IN (NULL, 2)").await.unwrap();
    assert_eq!(v, Some(None));
    // A match still wins over the NULL.
    let n: i64 = c
        .query_first("SELECT 2 IN (NULL, 2)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 1);
    // No NULL, no match -> FALSE.
    let n: i64 = c.query_first("SELECT 3 IN (1, 2)").await.unwrap().unwrap();
    assert_eq!(n, 0);

    // Added functions.
    let n: i64 = c.query_first("SELECT BIT_COUNT(7)").await.unwrap().unwrap();
    assert_eq!(n, 3);
    let n: i64 = c
        .query_first("SELECT TO_DAYS('2024-01-01')")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 739251);
    let s: String = c
        .query_first("SELECT INSERT('abcd', 2, 1, 'XY')")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s, "aXYcd");
    let s: String = c
        .query_first("SELECT CONV('ff', 16, 10)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s, "255");
}

// Regression for the third differential batch (ESQL-15): `!` prefix via a
// precedence-preserving rewrite, NOT/BETWEEN three-valued logic, the added
// ORD/BIN/OCT/CRC32, and unsigned bit aggregates.
#[tokio::test]
async fn mysql_semantics_batch3() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // `!` logical NOT with preserved precedence.
    let n: i64 = c.query_first("SELECT !0").await.unwrap().unwrap();
    assert_eq!(n, 1);
    let n: i64 = c.query_first("SELECT !5").await.unwrap().unwrap();
    assert_eq!(n, 0);
    let n: i64 = c.query_first("SELECT !(1 = 1)").await.unwrap().unwrap();
    assert_eq!(n, 0);
    let n: i64 = c.query_first("SELECT !0 = 0").await.unwrap().unwrap(); // (!0)=0 -> 1=0 -> 0
    assert_eq!(n, 0);
    // `!=` must still parse as not-equal.
    let n: i64 = c.query_first("SELECT 1 != 2").await.unwrap().unwrap();
    assert_eq!(n, 1);

    // Three-valued logic: NOT NULL, !NULL, and BETWEEN with a NULL bound -> NULL.
    for sql in [
        "SELECT NOT NULL",
        "SELECT !NULL",
        "SELECT 1 BETWEEN NULL AND 5",
    ] {
        let v: Option<Option<i64>> = c.query_first(sql).await.unwrap();
        assert_eq!(v, Some(None), "{sql}");
    }
    // But a determinable BETWEEN with a NULL bound is FALSE, not NULL.
    let n: i64 = c
        .query_first("SELECT 10 BETWEEN NULL AND 5")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 0);

    // Added functions.
    let n: i64 = c.query_first("SELECT ORD('A')").await.unwrap().unwrap();
    assert_eq!(n, 65);
    let s: String = c.query_first("SELECT BIN(5)").await.unwrap().unwrap();
    assert_eq!(s, "101");
    let s: String = c.query_first("SELECT OCT(8)").await.unwrap().unwrap();
    assert_eq!(s, "10");
    let n: i64 = c
        .query_first("SELECT CRC32('MySQL')")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 3259397556);

    // Unsigned bit aggregate.
    c.query_drop("CREATE TABLE b (id INT PRIMARY KEY, v BIGINT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO b VALUES (1, -1)").await.unwrap();
    let u: u64 = c
        .query_first("SELECT BIT_OR(v) FROM b")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(u, u64::MAX);
}

// Fine-grained privilege enforcement (ESQL-16): within the write tier, a user
// may perform only the *specific* action(s) granted (INSERT vs UPDATE vs DELETE),
// per table, and REVOKE removes only the named privilege.
#[tokio::test]
async fn fine_grained_privileges() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut a = srv.conn_as("root", "rootpw").await;
    a.query_drop("CREATE TABLE t (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    a.query_drop("INSERT INTO t VALUES (1,10),(2,20)")
        .await
        .unwrap();
    a.query_drop("CREATE USER 'ins' IDENTIFIED BY 'passw0rd'")
        .await
        .unwrap();
    a.query_drop("GRANT SELECT, INSERT ON t TO 'ins'")
        .await
        .unwrap();
    a.query_drop("CREATE USER 'del' IDENTIFIED BY 'passw0rd'")
        .await
        .unwrap();
    a.query_drop("GRANT SELECT, UPDATE, DELETE ON t TO 'del'")
        .await
        .unwrap();

    // Insert-only user: INSERT + SELECT allowed; UPDATE/DELETE denied.
    let mut ins = srv.conn_as("ins", "passw0rd").await;
    ins.query_drop("INSERT INTO t VALUES (3,30)").await.unwrap();
    assert!(ins.query_drop("UPDATE t SET v=1 WHERE id=1").await.is_err());
    assert!(ins.query_drop("DELETE FROM t WHERE id=2").await.is_err());
    let n: i64 = ins
        .query_first("SELECT COUNT(*) FROM t")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 3);

    // Update/delete user: those allowed; INSERT denied.
    let mut del = srv.conn_as("del", "passw0rd").await;
    del.query_drop("UPDATE t SET v=99 WHERE id=1")
        .await
        .unwrap();
    del.query_drop("DELETE FROM t WHERE id=2").await.unwrap();
    assert!(del.query_drop("INSERT INTO t VALUES (4,40)").await.is_err());

    // REVOKE UPDATE leaves DELETE intact.
    a.query_drop("REVOKE UPDATE ON t FROM 'del'").await.unwrap();
    let mut del2 = srv.conn_as("del", "passw0rd").await;
    assert!(del2
        .query_drop("UPDATE t SET v=1 WHERE id=1")
        .await
        .is_err());
    del2.query_drop("DELETE FROM t WHERE id=1").await.unwrap();
}

#[tokio::test]
async fn grant_and_revoke_reject_unselected_database_qualifiers() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    let database: String = root
        .query_first("SELECT DATABASE()")
        .await
        .unwrap()
        .unwrap();

    root.query_drop("CREATE TABLE grant_victim (id INT PRIMARY KEY, payload INT)")
        .await
        .unwrap();
    root.query_drop("INSERT INTO grant_victim VALUES (1, 10)")
        .await
        .unwrap();
    root.query_drop(format!(
        "CREATE TABLE `{database}.grant_victim` (id INT PRIMARY KEY, payload INT)"
    ))
    .await
    .unwrap();
    root.query_drop(format!(
        "INSERT INTO `{database}.grant_victim` VALUES (1, 100)"
    ))
    .await
    .unwrap();
    root.query_drop("CREATE TABLE `*.*` (id INT PRIMARY KEY, payload INT)")
        .await
        .unwrap();
    root.query_drop("INSERT INTO `*.*` VALUES (1, 1000)")
        .await
        .unwrap();
    for user in [
        "table_reader",
        "database_reader",
        "quoted_reader",
        "quoted_star_reader",
    ] {
        root.query_drop(format!("CREATE USER '{user}' IDENTIFIED BY 'passw0rd'"))
            .await
            .unwrap();
        // Reading is not what this is about: an UPDATE with a WHERE needs SELECT
        // as well (as in MySQL), so give it to every user and leave UPDATE as
        // the one privilege the qualifiers decide.
        root.query_drop(format!("GRANT SELECT ON *.* TO '{user}'"))
            .await
            .unwrap();
    }

    for sql in [
        "GRANT UPDATE ON missing_database.grant_victim TO 'table_reader'",
        "GRANT UPDATE ON missing_database.* TO 'database_reader'",
        "REVOKE UPDATE ON missing_database.grant_victim FROM 'table_reader'",
        "REVOKE UPDATE ON missing_database.* FROM 'database_reader'",
    ] {
        let error = root.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(error, mysql_async::Error::Server(ref error) if error.code == 1049),
            "{sql}: expected 1049, got {error:?}"
        );
    }

    let mut table_reader = srv.conn_as("table_reader", "passw0rd").await;
    let mut database_reader = srv.conn_as("database_reader", "passw0rd").await;
    assert!(table_reader
        .query_drop("UPDATE grant_victim SET payload = 20 WHERE id = 1")
        .await
        .is_err());
    assert!(database_reader
        .query_drop("UPDATE grant_victim SET payload = 30 WHERE id = 1")
        .await
        .is_err());

    root.query_drop(format!(
        "GRANT UPDATE ON `{database}.grant_victim` TO 'quoted_reader'"
    ))
    .await
    .unwrap();
    let mut quoted_reader = srv.conn_as("quoted_reader", "passw0rd").await;
    assert!(quoted_reader
        .query_drop("UPDATE grant_victim SET payload = 40 WHERE id = 1")
        .await
        .is_err());
    quoted_reader
        .query_drop(format!(
            "UPDATE `{database}.grant_victim` SET payload = 110 WHERE id = 1"
        ))
        .await
        .unwrap();

    root.query_drop("GRANT UPDATE ON `*.*` TO 'quoted_star_reader'")
        .await
        .unwrap();
    let mut quoted_star_reader = srv.conn_as("quoted_star_reader", "passw0rd").await;
    assert!(quoted_star_reader
        .query_drop("UPDATE grant_victim SET payload = 50 WHERE id = 1")
        .await
        .is_err());
    quoted_star_reader
        .query_drop("UPDATE `*.*` SET payload = 1010 WHERE id = 1")
        .await
        .unwrap();

    root.query_drop(format!(
        "GRANT UPDATE ON {database}.grant_victim TO 'table_reader'"
    ))
    .await
    .unwrap();
    root.query_drop(format!("GRANT UPDATE ON {database}.* TO 'database_reader'"))
        .await
        .unwrap();
    table_reader
        .query_drop("UPDATE grant_victim SET payload = 20 WHERE id = 1")
        .await
        .unwrap();
    database_reader
        .query_drop("UPDATE grant_victim SET payload = 30 WHERE id = 1")
        .await
        .unwrap();
}

// Faceted search (ESQL-17): FACET(col[, n]) returns a value->count JSON object
// over the matched rows, computed in the same single-pass aggregation, and
// composes with WHERE / MATCH / GROUP BY.
#[tokio::test]
async fn faceted_search() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE docs (id INT PRIMARY KEY, title TEXT, category VARCHAR(16), brand VARCHAR(16), price INT)")
        .await
        .unwrap();
    for (id, title, cat, brand, price) in [
        (1, "rust database engine", "db", "acme", 100),
        (2, "rust web framework", "web", "acme", 50),
        (3, "python database tool", "db", "globex", 80),
        (4, "rust systems programming", "sys", "acme", 120),
        (5, "rust database driver", "db", "initech", 60),
        (6, "go database", "db", "globex", 90),
    ] {
        c.query_drop(format!(
            "INSERT INTO docs VALUES ({id},'{title}','{cat}','{brand}',{price})"
        ))
        .await
        .unwrap();
    }

    // Multi-facet + total in one pass (ordered count desc, then value asc).
    let (cats, brands, total): (String, String, i64) = c
        .query_first("SELECT FACET(category), FACET(brand), COUNT(*) FROM docs")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cats, r#"{"db": 4, "sys": 1, "web": 1}"#);
    assert_eq!(brands, r#"{"acme": 3, "globex": 2, "initech": 1}"#);
    assert_eq!(total, 6);

    // Top-N cap.
    let top2: String = c
        .query_first("SELECT FACET(brand, 2) FROM docs")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(top2, r#"{"acme": 3, "globex": 2}"#);

    // Composes with a WHERE filter.
    let filtered: String = c
        .query_first("SELECT FACET(category) FROM docs WHERE price >= 80")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(filtered, r#"{"db": 3, "sys": 1}"#);

    // Composes with a full-text MATCH.
    let searched: String = c
        .query_first("SELECT FACET(brand) FROM docs WHERE MATCH(title) AGAINST('python')")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(searched, r#"{"globex": 1}"#);

    // Composes with GROUP BY (facet within each group).
    let per_brand: Vec<(String, String)> = c
        .query("SELECT brand, FACET(category) FROM docs GROUP BY brand ORDER BY brand")
        .await
        .unwrap();
    assert_eq!(per_brand[1], ("globex".into(), r#"{"db": 2}"#.into()));
}

// RIGHT-join streaming (ESQL-6): a two-table RIGHT join is streamed (rewritten to
// B LEFT JOIN A with the output columns reordered back to A, B), for both the
// ORDER BY and GROUP BY shapes, keeping every right-side row.
#[tokio::test]
async fn right_join_streams_correctly() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE fact (id INT PRIMARY KEY, uid INT, amount INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE dim (uid INT PRIMARY KEY, name VARCHAR(16))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO fact VALUES (1,10,100),(2,10,50),(3,20,80)")
        .await
        .unwrap();
    // uid 30 has no matching fact row -> RIGHT join must keep it with NULLs.
    c.query_drop("INSERT INTO dim VALUES (10,'ten'),(20,'twenty'),(30,'thirty')")
        .await
        .unwrap();

    // ORDER BY path: every dim row kept; the unmatched one has NULL fact columns.
    let rows: Vec<(Option<i64>, Option<i64>, i64, String)> = c
        .query(
            "SELECT fact.id, fact.amount, dim.uid, dim.name \
             FROM fact RIGHT JOIN dim ON fact.uid = dim.uid \
             ORDER BY dim.uid, fact.id",
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (Some(1), Some(100), 10, "ten".into()),
            (Some(2), Some(50), 10, "ten".into()),
            (Some(3), Some(80), 20, "twenty".into()),
            (None, None, 30, "thirty".into()),
        ]
    );

    // SELECT * column order must be (fact.id, fact.uid, fact.amount, dim.uid,
    // dim.name) as MySQL lists it (fact.* before dim.*). Read by position to keep
    // the assertion type simple.
    let star: Vec<mysql_async::Row> = c
        .query("SELECT * FROM fact RIGHT JOIN dim ON fact.uid = dim.uid ORDER BY dim.uid")
        .await
        .unwrap();
    let first = &star[0];
    assert_eq!(first.get::<i64, _>(0).unwrap(), 1); // fact.id
    assert_eq!(first.get::<i64, _>(2).unwrap(), 100); // fact.amount
    assert_eq!(first.get::<i64, _>(3).unwrap(), 10); // dim.uid
    assert_eq!(first.get::<String, _>(4).unwrap(), "ten"); // dim.name
    let last = &star[3];
    assert_eq!(last.get::<Option<i64>, _>(0).unwrap(), None); // fact.id NULL
    assert_eq!(last.get::<i64, _>(3).unwrap(), 30); // dim.uid
    assert_eq!(last.get::<String, _>(4).unwrap(), "thirty");

    // GROUP BY path: aggregate over the right-preserved rows.
    let g: Vec<(String, i64, Option<i64>)> = c
        .query(
            "SELECT dim.name, COUNT(fact.id) AS n, SUM(fact.amount) AS s \
             FROM fact RIGHT JOIN dim ON fact.uid = dim.uid \
             GROUP BY dim.name ORDER BY dim.name",
        )
        .await
        .unwrap();
    assert_eq!(
        g,
        vec![
            ("ten".into(), 2, Some(150)),
            ("thirty".into(), 0, None),
            ("twenty".into(), 1, Some(80)),
        ]
    );
}

// Percentile aggregate (ESQL-18): PERCENTILE/QUANTILE/MEDIAN via percentile_cont
// (linear interpolation), for metrics p50/p95/p99. Composes with GROUP BY.
#[tokio::test]
async fn percentile_aggregate() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE req (id INT PRIMARY KEY, service VARCHAR(8), latency INT)")
        .await
        .unwrap();
    // service 'a' = 1..=100, service 'b' = {10,20,30}.
    for i in 1..=100 {
        c.query_drop(format!("INSERT INTO req VALUES ({i}, 'a', {i})"))
            .await
            .unwrap();
    }
    for (i, v) in [(201, 10), (202, 20), (203, 30)] {
        c.query_drop(format!("INSERT INTO req VALUES ({i}, 'b', {v})"))
            .await
            .unwrap();
    }

    let p50: f64 = c
        .query_first("SELECT PERCENTILE(latency, 0.5) FROM req WHERE service='a'")
        .await
        .unwrap()
        .unwrap();
    assert!((p50 - 50.5).abs() < 1e-9, "p50 = {p50}");
    let p95: f64 = c
        .query_first("SELECT PERCENTILE(latency, 0.95) FROM req WHERE service='a'")
        .await
        .unwrap()
        .unwrap();
    assert!((p95 - 95.05).abs() < 1e-9, "p95 = {p95}");
    let median: f64 = c
        .query_first("SELECT MEDIAN(latency) FROM req WHERE service='a'")
        .await
        .unwrap()
        .unwrap();
    assert!((median - 50.5).abs() < 1e-9);
    let q90: f64 = c
        .query_first("SELECT QUANTILE(latency, 0.9) FROM req WHERE service='a'")
        .await
        .unwrap()
        .unwrap();
    assert!((q90 - 90.1).abs() < 1e-9, "q90 = {q90}");

    // GROUP BY per service.
    let g: Vec<(String, f64)> = c
        .query(
            "SELECT service, PERCENTILE(latency, 0.95) FROM req GROUP BY service ORDER BY service",
        )
        .await
        .unwrap();
    assert!((g[0].1 - 95.05).abs() < 1e-9); // a
    assert!((g[1].1 - 29.0).abs() < 1e-9); // b

    // Empty group -> NULL.
    let empty: Option<Option<f64>> = c
        .query_first("SELECT PERCENTILE(latency, 0.95) FROM req WHERE 1=0")
        .await
        .unwrap();
    assert_eq!(empty, Some(None));
}

// GROUP BY expression (ESQL-19): group by an arbitrary expression (time-bucketing,
// arithmetic), not just a plain column, so observability time-bucket queries work.
#[tokio::test]
async fn group_by_expression() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE logs (id INT PRIMARY KEY, ts DATETIME, status INT, latency INT)")
        .await
        .unwrap();
    // 120 rows across two minutes; every 10th is a 500.
    for i in 0..120 {
        let ts = format!("2026-07-17 10:{:02}:{:02}", i / 60, i % 60);
        let status = if i % 10 == 0 { 500 } else { 200 };
        c.query_drop(format!(
            "INSERT INTO logs VALUES ({i}, '{ts}', {status}, {})",
            i % 50
        ))
        .await
        .unwrap();
    }

    // Time-bucket by minute: reqs, errors, and p95 per minute.
    let rows: Vec<(String, i64, i64)> = c
        .query(
            "SELECT DATE_FORMAT(ts, '%Y-%m-%d %H:%i:00') AS m, COUNT(*), SUM(status >= 500) \
             FROM logs GROUP BY DATE_FORMAT(ts, '%Y-%m-%d %H:%i:00') ORDER BY m",
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            ("2026-07-17 10:00:00".into(), 60, 6),
            ("2026-07-17 10:01:00".into(), 60, 6),
        ]
    );

    // With full-group enforcement disabled, MySQL permits ordering groups by a
    // representative source value that is not part of the returned projection.
    // With it (MySQL's default) the ORDER BY is 1055.
    c.query_drop("SET sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'")
        .await
        .unwrap();
    let rows: Vec<(String, i64)> = c
        .query(
            "SELECT DATE_FORMAT(ts, '%Y-%m-%d') AS day, COUNT(*)
             FROM logs GROUP BY day ORDER BY ts DESC",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![("2026-07-17".into(), 120)]);

    let rows: Vec<(String, i64)> = c
        .query(
            "SELECT DATE_FORMAT(ts, '%Y-%m-%d %H:%i:00') AS bucket, COUNT(*) \
             FROM logs GROUP BY bucket ORDER BY bucket",
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            ("2026-07-17 10:00:00".into(), 60),
            ("2026-07-17 10:01:00".into(), 60),
        ]
    );

    // Arithmetic grouping (status class).
    let klass: Vec<(i64, i64)> = c
        .query("SELECT status DIV 100 AS k, COUNT(*) FROM logs GROUP BY status DIV 100 ORDER BY k")
        .await
        .unwrap();
    assert_eq!(klass, vec![(2, 108), (5, 12)]);

    // Group expression composes with a percentile aggregate (ordering by the
    // projected bucket alias, as observability queries do).
    let p95: Vec<(i64, f64)> = c
        .query("SELECT status DIV 100 AS k, PERCENTILE(latency, 0.95) FROM logs GROUP BY status DIV 100 ORDER BY k")
        .await
        .unwrap();
    assert_eq!(p95.len(), 2);
    assert!(p95[0].1 > 0.0);
}

#[tokio::test]
async fn grouped_wildcard_projects_a_representative_row() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE events (id INT PRIMARY KEY, category VARCHAR(8), amount INT, ended_at DATETIME)",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO events VALUES
         (1, 'a', 10, NULL), (2, 'a', 20, NULL), (3, 'b', 30, NULL)",
    )
    .await
    .unwrap();

    // Without ONLY_FULL_GROUP_BY, which refuses this (1055), as MySQL does.
    c.query_drop("SET sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'")
        .await
        .unwrap();
    let rows: Vec<(i64, String, i64, Option<String>)> = c
        .query(
            "SELECT * FROM events
             WHERE ended_at IS NULL
             GROUP BY category
             ORDER BY category",
        )
        .await
        .unwrap();

    assert_eq!(rows.len(), 2);
    assert!(
        matches!(&rows[0], (1, category, 10, None) if category == "a")
            || matches!(&rows[0], (2, category, 20, None) if category == "a")
    );
    assert!(matches!(&rows[1], (3, category, 30, None) if category == "b"));
}

// Indexed ORDER BY ... LIMIT (ESQL-20): reverse primary-key scan and secondary-
// index ordered scan return correct top-N without a full sort. Correctness is
// checked against a locally computed expectation.
#[tokio::test]
async fn indexed_order_by_limit() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, revenue INT NOT NULL)")
        .await
        .unwrap();
    // Deterministic pseudo-random revenue values.
    let mut shadow: Vec<(i64, i64)> = Vec::new();
    let mut vals = String::new();
    let mut seed: u64 = 0x1234_5678;
    for id in 1..=2000i64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let rev = ((seed >> 20) % 1_000_000) as i64;
        shadow.push((id, rev));
        if !vals.is_empty() {
            vals.push(',');
        }
        vals.push_str(&format!("({id},{rev})"));
    }
    c.query_drop(format!("INSERT INTO t VALUES {vals}"))
        .await
        .unwrap();
    c.query_drop("CREATE INDEX ix_rev ON t (revenue)")
        .await
        .unwrap();

    // Reverse PK: ORDER BY id DESC LIMIT 40.
    let got: Vec<i64> = c
        .query("SELECT id FROM t ORDER BY id DESC LIMIT 40")
        .await
        .unwrap();
    let exp: Vec<i64> = (1961..=2000).rev().collect();
    assert_eq!(got, exp, "reverse PK top-N");

    // Secondary index ASC: ORDER BY revenue LIMIT 40 (compare the ordered values).
    let got: Vec<(i64, i64)> = c
        .query("SELECT id, revenue FROM t ORDER BY revenue LIMIT 40")
        .await
        .unwrap();
    let mut by_rev = shadow.clone();
    by_rev.sort_by_key(|&(id, rev)| (rev, id));
    let exp_vals: Vec<i64> = by_rev.iter().take(40).map(|&(_, r)| r).collect();
    let got_vals: Vec<i64> = got.iter().map(|&(_, r)| r).collect();
    assert_eq!(got_vals, exp_vals, "secondary index ASC top-N values");

    // Secondary index DESC.
    let got: Vec<(i64, i64)> = c
        .query("SELECT id, revenue FROM t ORDER BY revenue DESC LIMIT 40")
        .await
        .unwrap();
    let mut by_rev_d = shadow.clone();
    by_rev_d.sort_by_key(|&(id, rev)| (std::cmp::Reverse(rev), id));
    let exp_vals: Vec<i64> = by_rev_d.iter().take(40).map(|&(_, r)| r).collect();
    let got_vals: Vec<i64> = got.iter().map(|&(_, r)| r).collect();
    assert_eq!(got_vals, exp_vals, "secondary index DESC top-N values");

    // OFFSET is honoured on the ordered walk.
    let got: Vec<i64> = c
        .query("SELECT revenue FROM t ORDER BY revenue LIMIT 10 OFFSET 20")
        .await
        .unwrap();
    let exp_vals: Vec<i64> = by_rev.iter().skip(20).take(10).map(|&(_, r)| r).collect();
    assert_eq!(got, exp_vals, "ordered walk with OFFSET");

    // Deep OFFSET: the index-level skip steps over pre-offset rows without a row
    // lookup, and must return exactly the same page as a full sort.
    let got: Vec<i64> = c
        .query("SELECT revenue FROM t ORDER BY revenue LIMIT 5 OFFSET 1900")
        .await
        .unwrap();
    let exp_vals: Vec<i64> = by_rev.iter().skip(1900).take(5).map(|&(_, r)| r).collect();
    assert_eq!(got, exp_vals, "secondary index deep OFFSET");

    // Deep OFFSET on the reverse PK walk.
    let got: Vec<i64> = c
        .query("SELECT id FROM t ORDER BY id DESC LIMIT 5 OFFSET 1900")
        .await
        .unwrap();
    let exp: Vec<i64> = (1..=2000).rev().skip(1900).take(5).collect();
    assert_eq!(got, exp, "reverse PK deep OFFSET");
}

// Filtered indexed ORDER BY ... LIMIT (ESQL-21): a residual WHERE is applied
// during the ordered walk (fast path), and a very selective residual falls back
// to the sorter -- both must be correct.
#[tokio::test]
async fn filtered_indexed_order_by_limit() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, revenue INT NOT NULL, active INT NOT NULL)")
        .await
        .unwrap();
    let mut shadow: Vec<(i64, i64, i64)> = Vec::new();
    let mut vals = String::new();
    let mut seed: u64 = 0xDEAD_BEEF;
    for id in 1..=4000i64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let rev = ((seed >> 20) % 1_000_000) as i64;
        let active = ((seed >> 5) & 1) as i64; // ~50%
        shadow.push((id, rev, active));
        if !vals.is_empty() {
            vals.push(',');
        }
        vals.push_str(&format!("({id},{rev},{active})"));
    }
    c.query_drop(format!("INSERT INTO t VALUES {vals}"))
        .await
        .unwrap();
    c.query_drop("CREATE INDEX ix_rev ON t (revenue)")
        .await
        .unwrap();

    // Non-selective residual (active = 1, ~50%) -> served by the ordered walk.
    let got: Vec<i64> = c
        .query("SELECT revenue FROM t WHERE active = 1 ORDER BY revenue DESC LIMIT 40")
        .await
        .unwrap();
    let mut act: Vec<(i64, i64)> = shadow
        .iter()
        .filter(|&&(_, _, a)| a == 1)
        .map(|&(id, r, _)| (id, r))
        .collect();
    act.sort_by_key(|&(id, r)| (std::cmp::Reverse(r), id));
    let exp: Vec<i64> = act.iter().take(40).map(|&(_, r)| r).collect();
    assert_eq!(got, exp, "filtered ordered walk (non-selective, fast path)");

    // Filtered + OFFSET.
    let got: Vec<i64> = c
        .query("SELECT revenue FROM t WHERE active = 1 ORDER BY revenue DESC LIMIT 10 OFFSET 15")
        .await
        .unwrap();
    let exp: Vec<i64> = act.iter().skip(15).take(10).map(|&(_, r)| r).collect();
    assert_eq!(got, exp, "filtered ordered walk with OFFSET");

    // Very selective residual (few matches) -> budget bail -> sorter fallback,
    // still correct. Force an immediate bail via a tiny budget.
    std::env::set_var("ELYRASQL_ORDER_SCAN_BUDGET", "1");
    let got: Vec<i64> = c
        .query("SELECT id FROM t WHERE revenue < 2000 ORDER BY revenue LIMIT 40")
        .await
        .unwrap();
    std::env::remove_var("ELYRASQL_ORDER_SCAN_BUDGET");
    let mut small: Vec<(i64, i64)> = shadow
        .iter()
        .filter(|&&(_, r, _)| r < 2000)
        .map(|&(id, r, _)| (id, r))
        .collect();
    small.sort_by_key(|&(id, r)| (r, id));
    let exp: Vec<i64> = small.iter().take(40).map(|&(id, _)| id).collect();
    assert_eq!(
        got, exp,
        "selective residual falls back to sorter, still correct"
    );
}

// Nullable indexed ORDER BY ... LIMIT (ESQL-22): the index omits NULL-keyed rows,
// so the NULL block is spliced in -- last for DESC, first for ASC (MySQL order).
#[tokio::test]
async fn nullable_indexed_order_by_limit() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, revenue INT)")
        .await
        .unwrap();
    // ~1 in 8 rows has a NULL revenue.
    let mut shadow: Vec<(i64, Option<i64>)> = Vec::new();
    let mut vals = String::new();
    let mut seed: u64 = 0x51ED;
    for id in 1..=3000i64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let is_null = (seed >> 3).is_multiple_of(8);
        let rev = if is_null {
            None
        } else {
            Some(((seed >> 20) % 1_000_000) as i64)
        };
        shadow.push((id, rev));
        if !vals.is_empty() {
            vals.push(',');
        }
        match rev {
            Some(v) => vals.push_str(&format!("({id},{v})")),
            None => vals.push_str(&format!("({id},NULL)")),
        }
    }
    c.query_drop(format!("INSERT INTO t VALUES {vals}"))
        .await
        .unwrap();
    c.query_drop("CREATE INDEX idx_revenue ON t (revenue)")
        .await
        .unwrap();

    // DESC: non-NULL descending, NULLs last. Compare the revenue sequence
    // (NULL-keyed rows are ties, so only the value order is well-defined).
    let got: Vec<Option<i64>> = c
        .query_map(
            "SELECT revenue FROM t ORDER BY revenue DESC LIMIT 40",
            |rev: Option<i64>| rev,
        )
        .await
        .unwrap();
    let mut desc = shadow.clone();
    desc.sort_by_key(|&(id, r)| (r.is_none(), std::cmp::Reverse(r), id));
    let exp: Vec<Option<i64>> = desc.iter().take(40).map(|&(_, r)| r).collect();
    assert_eq!(got, exp, "DESC nullable: non-NULL desc then NULLs");

    // ASC: NULLs first, then non-NULL ascending.
    let got: Vec<Option<i64>> = c
        .query_map(
            "SELECT revenue FROM t ORDER BY revenue LIMIT 40",
            |rev: Option<i64>| rev,
        )
        .await
        .unwrap();
    let mut asc = shadow.clone();
    asc.sort_by_key(|&(id, r)| (r.is_some(), r, id));
    let exp: Vec<Option<i64>> = asc.iter().take(40).map(|&(_, r)| r).collect();
    assert_eq!(got, exp, "ASC nullable: NULLs first then non-NULL asc");

    // ASC with OFFSET spanning the NULL/non-NULL boundary.
    let got: Vec<Option<i64>> = c
        .query_map(
            "SELECT revenue FROM t ORDER BY revenue LIMIT 20 OFFSET 30",
            |rev: Option<i64>| rev,
        )
        .await
        .unwrap();
    let exp: Vec<Option<i64>> = asc.iter().skip(30).take(20).map(|&(_, r)| r).collect();
    assert_eq!(got, exp, "ASC nullable with OFFSET");
}

// Compound ORDER BY with a PK tiebreaker (ESQL-25): a non-unique secondary index
// stores (value, clustered pk), so walking it also orders by the trailing PK --
// the stable-pagination pattern `ORDER BY <col> DESC, id DESC`.
#[tokio::test]
async fn compound_order_by_pk_tiebreaker() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, revenue INT)")
        .await
        .unwrap();
    // Low-cardinality revenue so the id tiebreaker actually decides order; ~1/16
    // rows NULL.
    let mut shadow: Vec<(i64, Option<i64>)> = Vec::new();
    let mut vals = String::new();
    let mut seed: u64 = 0xC0FFEE;
    for id in 1..=3000i64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let rev = if (seed >> 7).is_multiple_of(16) {
            None
        } else {
            Some(((seed >> 20) % 20) as i64)
        };
        shadow.push((id, rev));
        if !vals.is_empty() {
            vals.push(',');
        }
        match rev {
            Some(v) => vals.push_str(&format!("({id},{v})")),
            None => vals.push_str(&format!("({id},NULL)")),
        }
    }
    c.query_drop(format!("INSERT INTO t VALUES {vals}"))
        .await
        .unwrap();
    c.query_drop("CREATE INDEX ix_rev ON t (revenue)")
        .await
        .unwrap();

    // DESC, id DESC: non-NULL by (revenue desc, id desc); NULLs last.
    let got: Vec<i64> = c
        .query("SELECT id FROM t ORDER BY revenue DESC, id DESC LIMIT 40")
        .await
        .unwrap();
    let mut desc = shadow.clone();
    desc.sort_by_key(|&(id, r)| (r.is_none(), std::cmp::Reverse(r), std::cmp::Reverse(id)));
    let exp: Vec<i64> = desc.iter().take(40).map(|&(id, _)| id).collect();
    assert_eq!(got, exp, "compound DESC with id tiebreaker");

    // Same, deep-ish OFFSET.
    let got: Vec<i64> = c
        .query("SELECT id FROM t ORDER BY revenue DESC, id DESC LIMIT 20 OFFSET 500")
        .await
        .unwrap();
    let exp: Vec<i64> = desc.iter().skip(500).take(20).map(|&(id, _)| id).collect();
    assert_eq!(got, exp, "compound DESC tiebreaker with OFFSET");
}

// NULL-indexed ordered walk (ESQL-24): a single-column index now stores NULL-keyed
// rows under the indexnull:: keyspace, so ORDER BY on a nullable column -- ASC or
// DESC, with a PK tiebreaker -- is a complete index walk (no data scan, no
// fallback), and stays correct across mutations.
#[tokio::test]
async fn null_indexed_order_walk() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, revenue INT)")
        .await
        .unwrap();
    // ~1/8 NULL, low cardinality so the id tiebreaker decides ties.
    let mut shadow: std::collections::HashMap<i64, Option<i64>> = std::collections::HashMap::new();
    let mut vals = String::new();
    let mut seed: u64 = 0x24;
    for id in 1..=2500i64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let rev = if (seed >> 5).is_multiple_of(8) {
            None
        } else {
            Some(((seed >> 20) % 30) as i64)
        };
        shadow.insert(id, rev);
        if !vals.is_empty() {
            vals.push(',');
        }
        match rev {
            Some(v) => vals.push_str(&format!("({id},{v})")),
            None => vals.push_str(&format!("({id},NULL)")),
        }
    }
    c.query_drop(format!("INSERT INTO t VALUES {vals}"))
        .await
        .unwrap();
    c.query_drop("CREATE INDEX idx_revenue ON t (revenue)")
        .await
        .unwrap();

    // Mutations must keep the NULL entries consistent.
    c.query_drop("UPDATE t SET revenue = NULL WHERE id <= 20")
        .await
        .unwrap();
    c.query_drop("UPDATE t SET revenue = 5 WHERE id BETWEEN 100 AND 110")
        .await
        .unwrap();
    c.query_drop("DELETE FROM t WHERE id BETWEEN 300 AND 350")
        .await
        .unwrap();
    for id in 1..=20 {
        shadow.insert(id, None);
    }
    for id in 100..=110 {
        shadow.insert(id, Some(5));
    }
    for id in 300..=350 {
        shadow.remove(&id);
    }

    let asc_key = |&(id, r): &(i64, Option<i64>)| (r.is_some(), r, id);
    let desc_key =
        |&(id, r): &(i64, Option<i64>)| (r.is_none(), std::cmp::Reverse(r), std::cmp::Reverse(id));
    let mut rows: Vec<(i64, Option<i64>)> = shadow.iter().map(|(&id, &r)| (id, r)).collect();

    // ASC, id ASC: NULLs first (ordered by id), then ascending.
    let got: Vec<i64> = c
        .query("SELECT id FROM t ORDER BY revenue ASC, id ASC LIMIT 40")
        .await
        .unwrap();
    rows.sort_by_key(asc_key);
    let exp: Vec<i64> = rows.iter().take(40).map(|&(id, _)| id).collect();
    assert_eq!(got, exp, "nullable ASC with id tiebreaker (indexed NULLs)");

    // ASC with OFFSET spanning the NULL/non-NULL boundary.
    let got: Vec<i64> = c
        .query("SELECT id FROM t ORDER BY revenue ASC, id ASC LIMIT 20 OFFSET 30")
        .await
        .unwrap();
    let exp: Vec<i64> = rows.iter().skip(30).take(20).map(|&(id, _)| id).collect();
    assert_eq!(got, exp, "nullable ASC OFFSET across boundary");

    // DESC, id DESC: descending, then NULLs last (ordered by id desc).
    let got: Vec<i64> = c
        .query("SELECT id FROM t ORDER BY revenue DESC, id DESC LIMIT 40")
        .await
        .unwrap();
    rows.sort_by_key(desc_key);
    let exp: Vec<i64> = rows.iter().take(40).map(|&(id, _)| id).collect();
    assert_eq!(got, exp, "nullable DESC with id tiebreaker (indexed NULLs)");
}

// N-table (3+) left-deep join streaming (ESQL-29): a chain of INNER/LEFT equi
// joins with ORDER BY / GROUP BY must stream (build_join_chain) and be correct.
// Locks in the capability so it cannot silently regress to the materialising path.
#[tokio::test]
async fn multi_table_join_streams_correctly() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE a (id INT PRIMARY KEY, bid INT, v INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE b (id INT PRIMARY KEY, cid INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE d (id INT PRIMARY KEY, region INT)")
        .await
        .unwrap();
    for i in 1..=200i64 {
        c.query_drop(format!(
            "INSERT INTO a VALUES ({i}, {}, {})",
            (i % 50) + 1,
            i * 10
        ))
        .await
        .unwrap();
    }
    for i in 1..=50i64 {
        c.query_drop(format!("INSERT INTO b VALUES ({i}, {})", (i % 10) + 1))
            .await
            .unwrap();
    }
    for i in 1..=10i64 {
        c.query_drop(format!("INSERT INTO d VALUES ({i}, {})", i))
            .await
            .unwrap();
    }

    // 3-table chain + ORDER BY + LIMIT (streaming_join_order over build_join_chain).
    let ids: Vec<i64> = c
        .query(
            "SELECT a.id FROM a JOIN b ON a.bid = b.id JOIN d ON b.cid = d.id \
             ORDER BY a.id DESC LIMIT 5",
        )
        .await
        .unwrap();
    assert_eq!(ids, vec![200, 199, 198, 197, 196]);

    // 3-table chain + GROUP BY (streaming_join_aggregate); every a-row joins.
    let total: i64 = c
        .query_first("SELECT SUM(a.v) FROM a JOIN b ON a.bid = b.id JOIN d ON b.cid = d.id")
        .await
        .unwrap()
        .unwrap();
    let expected: i64 = (1..=200).map(|i| i * 10).sum();
    assert_eq!(total, expected, "3-table INNER chain keeps all 200 a-rows");

    // 3-table LEFT chain keeps all driving rows.
    let cnt: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM a LEFT JOIN b ON a.bid = b.id LEFT JOIN d ON b.cid = d.id",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cnt, 200);
}

// A query-supplied NTILE bucket count must cost O(rows), not O(buckets): before
// this was fixed, NTILE(1e12) spun a CPU core forever (and survived client
// disconnect), so a tiny query could take the whole server down. Also pins the
// MySQL-verified distribution.
#[tokio::test]
async fn ntile_is_bounded_by_row_count() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE nt (id INT PRIMARY KEY)")
        .await
        .unwrap();
    for i in 1..=10 {
        c.query_drop(format!("INSERT INTO nt VALUES ({i})"))
            .await
            .unwrap();
    }
    // Distributions verified against real MySQL 8.4.
    for (buckets, want) in [
        (3u64, vec![1, 1, 1, 1, 2, 2, 2, 3, 3, 3]),
        (4, vec![1, 1, 1, 2, 2, 2, 3, 3, 4, 4]),
        (7, vec![1, 1, 2, 2, 3, 3, 4, 5, 6, 7]),
        (20, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
    ] {
        let got: Vec<i64> = c
            .query(format!(
                "SELECT NTILE({buckets}) OVER (ORDER BY id) FROM nt"
            ))
            .await
            .unwrap();
        assert_eq!(got, want, "NTILE({buckets})");
    }
    // The DoS case: a huge bucket count must return immediately (each row in its
    // own bucket, extra buckets empty - MySQL's answer too).
    let started = std::time::Instant::now();
    let got: Vec<i64> = c
        .query("SELECT NTILE(1000000000000) OVER (ORDER BY id) FROM nt")
        .await
        .unwrap();
    assert_eq!(got, (1..=10).collect::<Vec<i64>>());
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "NTILE with a huge bucket count must not iterate buckets"
    );
}

// String-expanding functions must not allocate unbounded memory: past the byte
// budget they return NULL, exactly as MySQL does past max_allowed_packet.
#[tokio::test]
async fn string_expansion_is_bounded() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    // Within budget: normal results.
    let n: Option<u64> = c.query_first("SELECT LENGTH(SPACE(100))").await.unwrap();
    assert_eq!(n, Some(Some(100)).flatten());
    let n: Option<u64> = c
        .query_first("SELECT LENGTH(REPEAT('ab', 500))")
        .await
        .unwrap();
    assert_eq!(n, Some(1000));
    let n: Option<u64> = c
        .query_first("SELECT LENGTH(LPAD('a', 8, '-'))")
        .await
        .unwrap();
    assert_eq!(n, Some(8));
    // Over budget: NULL, not a multi-gigabyte allocation (MySQL-verified).
    for q in [
        "SELECT LENGTH(SPACE(10000000000))",
        "SELECT LENGTH(REPEAT('x', 200000000))",
        "SELECT LENGTH(LPAD('a', 10000000000, '-'))",
        "SELECT LENGTH(RPAD('a', 10000000000, '-'))",
    ] {
        let n: Option<Option<u64>> = c.query_first(q).await.unwrap();
        assert_eq!(n, Some(None), "{q} must be NULL, not a huge allocation");
    }
}

// MySQL reports *changed* rows, not matched rows, and upserts carry a specific
// convention on top of that: 1 for an inserted row, 2 for an updated one, 0 when
// the "update" assigns the values the row already had. The 1-vs-2 distinction is
// the documented way for a client to tell an insert from an update, so
// updateOrCreate-style flows read it directly. Every count below was measured
// against MySQL 8.4 rather than inferred from the manual, which documents only
// the 1-or-2 pair and not the REPLACE-identical case.
#[tokio::test]
async fn affected_rows_follow_mysql_changed_row_counts() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE ar (id INT PRIMARY KEY, n INT)")
        .await
        .unwrap();

    macro_rules! affected {
        ($sql:expr, $want:expr, $why:expr) => {{
            c.query_drop($sql).await.unwrap();
            assert_eq!(c.affected_rows(), $want, "{}: {}", $sql, $why);
        }};
    }

    // INSERT ... ON DUPLICATE KEY UPDATE.
    let odku = "INSERT INTO ar VALUES (1,10) ON DUPLICATE KEY UPDATE n=VALUES(n)";
    affected!(odku, 1, "inserted as a new row");
    let changed = "INSERT INTO ar VALUES (1,20) ON DUPLICATE KEY UPDATE n=VALUES(n)";
    affected!(changed, 2, "existing row updated");
    affected!(changed, 0, "set to the values it already had");
    affected!(
        "INSERT INTO ar VALUES (1,30),(2,40) ON DUPLICATE KEY UPDATE n=VALUES(n)",
        3,
        "one update plus one insert"
    );
    // Two rows of the same statement colliding with each other count the same
    // way: the first inserts, the second updates it.
    affected!(
        "INSERT INTO ar VALUES (5,1),(5,2) ON DUPLICATE KEY UPDATE n=VALUES(n)",
        3,
        "same-statement collision"
    );
    affected!(
        "INSERT INTO ar VALUES (7,1),(7,1) ON DUPLICATE KEY UPDATE n=VALUES(n)",
        1,
        "same-statement collision that changes nothing"
    );

    // REPLACE counts the delete plus the insert -- but 1, not 2, when the
    // replacement is identical, because nothing is deleted.
    affected!("REPLACE INTO ar VALUES (3,50)", 1, "inserted");
    affected!("REPLACE INTO ar VALUES (3,60)", 2, "replaced");
    affected!("REPLACE INTO ar VALUES (3,60)", 1, "identical replacement");

    // Plain DML, for contrast.
    affected!(
        "INSERT IGNORE INTO ar VALUES (1,99)",
        0,
        "duplicate skipped"
    );
    affected!("INSERT INTO ar VALUES (4,70)", 1, "plain insert");
    affected!("UPDATE ar SET n=71 WHERE id=4", 1, "row changed");
    affected!(
        "UPDATE ar SET n=71 WHERE id=4",
        0,
        "matched but unchanged is 0, not 1"
    );
    affected!("UPDATE ar SET n=1 WHERE id=999", 0, "no match");
    affected!("DELETE FROM ar WHERE id=4", 1, "deleted");
}

/// `INSERT IGNORE` and `REPLACE` checked only the primary key: `INSERT IGNORE`
/// wrote a row that duplicated a unique key, and `REPLACE` wrote it beside the
/// row it should have replaced, so the unique key held two rows. And `REPLACE`
/// never applied a foreign key's `ON DELETE` to the row it replaced. Each case
/// as MySQL 8.4 answers it: the affected rows, then the table.
#[tokio::test]
async fn insert_ignore_and_replace_honour_unique_keys() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    let cases: &[(&str, &str, &str, u64, &str)] = &[
        // (table, seed, statement, affected, rows after)
        (
            "pk",
            "(1,'a'),(2,'b')",
            "INSERT IGNORE INTO t VALUES (3,'a')",
            0,
            "1a 2b",
        ),
        (
            "pk",
            "(1,'a'),(2,'b')",
            "INSERT IGNORE INTO t VALUES (3,'c'),(4,'c'),(5,'d')",
            2,
            "1a 2b 3c 5d",
        ),
        (
            "pk",
            "(1,'a'),(2,'b')",
            "INSERT IGNORE INTO t VALUES (3,'A')",
            0,
            "1a 2b",
        ),
        (
            "pk",
            "(1,'a'),(2,'b')",
            "INSERT IGNORE INTO t VALUES (1,'z'),(9,'z')",
            1,
            "1a 2b 9z",
        ),
        (
            "pk",
            "(1,'a'),(2,'b')",
            "INSERT IGNORE INTO t SELECT id + 10, e FROM t",
            0,
            "1a 2b",
        ),
        (
            "pk",
            "(1,'a'),(2,'b')",
            "REPLACE INTO t VALUES (3,'a')",
            2,
            "2b 3a",
        ),
        (
            "pk",
            "(1,'a'),(2,'b')",
            "REPLACE INTO t VALUES (1,'b')",
            3,
            "1b",
        ),
        (
            "pk",
            "(1,'a'),(2,'b')",
            "REPLACE INTO t VALUES (1,'a')",
            2,
            "1a 2b",
        ),
        (
            "pk",
            "(1,'a'),(2,'b')",
            "REPLACE INTO t VALUES (5,'a'),(1,'q')",
            3,
            "1q 2b 5a",
        ),
        (
            "pk",
            "(1,'a'),(2,'b')",
            "REPLACE INTO t VALUES (3,'c'),(4,'c')",
            3,
            "1a 2b 4c",
        ),
        (
            "nopk",
            "(1,'a'),(2,'b')",
            "INSERT IGNORE INTO t VALUES (3,'a')",
            0,
            "1a 2b",
        ),
        (
            "nopk",
            "(1,'a'),(2,'b')",
            "INSERT IGNORE INTO t VALUES (3,'c'),(4,'c')",
            1,
            "1a 2b 3c",
        ),
        (
            "nopk",
            "(1,'a'),(2,'b')",
            "REPLACE INTO t VALUES (3,'a')",
            2,
            "2b 3a",
        ),
        (
            "nopk",
            "(1,'a'),(2,'b')",
            "REPLACE INTO t VALUES (3,NULL)",
            1,
            "1a 2b 3-",
        ),
    ];
    for (shape, seed, sql, want_affected, want_rows) in cases {
        c.query_drop("DROP TABLE IF EXISTS t").await.unwrap();
        c.query_drop(match *shape {
            "pk" => "CREATE TABLE t (id INT PRIMARY KEY, e VARCHAR(20), UNIQUE KEY ue (e))",
            _ => "CREATE TABLE t (id INT, e VARCHAR(20), UNIQUE KEY ue (e))",
        })
        .await
        .unwrap();
        c.query_drop(format!("INSERT INTO t VALUES {seed}"))
            .await
            .unwrap();
        c.query_drop(*sql)
            .await
            .unwrap_or_else(|e| panic!("{shape}: {sql}: {e}"));
        assert_eq!(c.affected_rows(), *want_affected, "{shape}: {sql}");
        let rows: Vec<(i64, Option<String>)> =
            c.query("SELECT id, e FROM t ORDER BY id").await.unwrap();
        let rows = rows
            .iter()
            .map(|(id, e)| format!("{id}{}", e.as_deref().unwrap_or("-")))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(rows, *want_rows, "{shape}: {sql}");
    }

    // A composite unique key, as reported: the duplicate was written.
    c.query_drop(
        "CREATE TABLE ab (id INT PRIMARY KEY AUTO_INCREMENT, a VARCHAR(32), b INT, \
         UNIQUE KEY u (a, b))",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO ab (a, b) VALUES ('x', 1)")
        .await
        .unwrap();
    let dup = c
        .query_drop("INSERT INTO ab (a, b) VALUES ('x', 1)")
        .await
        .unwrap_err();
    assert!(matches!(dup, mysql_async::Error::Server(ref e) if e.code == 1062));
    c.query_drop("INSERT IGNORE INTO ab (a, b) VALUES ('x', 1), ('x', 2), ('x', 2)")
        .await
        .unwrap();
    assert_eq!(c.affected_rows(), 1);
    let n: Option<i64> = c.query_first("SELECT COUNT(*) FROM ab").await.unwrap();
    assert_eq!(n, Some(2));

    // REPLACE deletes the replaced row as DELETE would: RESTRICT refuses it,
    // CASCADE deletes its children, also when the replacement is identical.
    for (action, sql, outcome) in [
        ("RESTRICT", "REPLACE INTO p VALUES (9,'a')", "refused"),
        ("RESTRICT", "REPLACE INTO p VALUES (1,'z')", "refused"),
        ("CASCADE", "REPLACE INTO p VALUES (9,'a')", "10 gone"),
        ("CASCADE", "REPLACE INTO p VALUES (1,'a')", "10 gone"),
        ("SET NULL", "REPLACE INTO p VALUES (1,'z')", "10 orphaned"),
    ] {
        c.query_drop("DROP TABLE IF EXISTS ch").await.unwrap();
        c.query_drop("DROP TABLE IF EXISTS p").await.unwrap();
        c.query_drop("CREATE TABLE p (id INT PRIMARY KEY, e VARCHAR(10), UNIQUE KEY ue (e))")
            .await
            .unwrap();
        c.query_drop(format!(
            "CREATE TABLE ch (id INT PRIMARY KEY, pid INT, \
             FOREIGN KEY (pid) REFERENCES p(id) ON DELETE {action})"
        ))
        .await
        .unwrap();
        c.query_drop("INSERT INTO p VALUES (1,'a'),(2,'b')")
            .await
            .unwrap();
        c.query_drop("INSERT INTO ch VALUES (10,1),(20,2)")
            .await
            .unwrap();
        let result = c.query_drop(sql).await;
        let children: Vec<(i64, Option<i64>)> =
            c.query("SELECT id, pid FROM ch ORDER BY id").await.unwrap();
        match outcome {
            "refused" => {
                assert!(result.is_err(), "{action}: {sql}");
                assert_eq!(children, vec![(10, Some(1)), (20, Some(2))]);
            }
            "10 gone" => {
                result.unwrap();
                assert_eq!(children, vec![(20, Some(2))], "{action}: {sql}");
            }
            _ => {
                result.unwrap();
                assert_eq!(children, vec![(10, None), (20, Some(2))], "{action}: {sql}");
            }
        }
    }
}

// Prepared statements are capped server-wide (MySQL's max_prepared_stmt_count),
// so the slot MUST be returned when a statement is closed. Preparing far more
// distinct statements than the limit (the driver evicts and closes as it goes)
// therefore has to keep working: if closing leaked its slot, this would start
// failing with error 1461 partway through.
#[tokio::test]
async fn prepared_statement_slots_are_reclaimed_on_close() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    // Comfortably more than the 16382 default limit.
    for i in 0..20_000u32 {
        // Distinct SQL each time so the driver cannot serve it from its cache;
        // it closes evicted statements, which must return their slots.
        let stmt = c
            .prep(format!("SELECT ? + {i}"))
            .await
            .unwrap_or_else(|e| panic!("prepare {i} failed (slot leak?): {e}"));
        let got: Option<u32> = c.exec_first(&stmt, (1u32,)).await.unwrap();
        assert_eq!(got, Some(i + 1));
        c.close(stmt).await.unwrap();
    }
}

#[tokio::test]
async fn revoked_select_user_connects_but_cannot_read_tables() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    root.query_drop("CREATE TABLE revoked_secrets (id INT PRIMARY KEY, secret TEXT)")
        .await
        .unwrap();
    root.query_drop("INSERT INTO revoked_secrets VALUES (1, 'classified')")
        .await
        .unwrap();
    root.query_drop("CREATE USER revoked_reader IDENTIFIED BY 'passw0rd'")
        .await
        .unwrap();
    root.query_drop("GRANT SELECT ON *.* TO revoked_reader")
        .await
        .unwrap();
    root.query_drop("REVOKE SELECT ON *.* FROM revoked_reader")
        .await
        .unwrap();

    let mut reader = srv.conn_as("revoked_reader", "passw0rd").await;
    let one: i64 = reader.query_first("SELECT 1").await.unwrap().unwrap();
    assert_eq!(one, 1);
    assert!(reader
        .query_drop("SELECT secret FROM revoked_secrets")
        .await
        .is_err());
}

/// `SHOW TABLES` applies its filter and lists views, as MySQL does: `LIKE`
/// (case-sensitive, as table names are, with the pattern in the column
/// header), `WHERE` over the columns, and `FULL` with `Table_type`. The filter
/// was ignored -- `SHOW TABLES LIKE 'nope'` listed every table, so a tool
/// asking whether a table exists always heard yes -- and views were missing.
#[tokio::test]
async fn show_tables_filters_and_lists_views() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE st_orders (id INT)",
        "CREATE TABLE st_order_lines (id INT)",
        "CREATE TABLE Mixed_Case (id INT)",
        "CREATE VIEW st_view AS SELECT 1 AS one",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let names = |rows: Vec<String>| rows;
    let all: Vec<String> = c.query("SHOW TABLES").await.unwrap();
    assert_eq!(
        names(all),
        ["Mixed_Case", "st_order_lines", "st_orders", "st_view"]
    );
    let exact: Vec<String> = c.query("SHOW TABLES LIKE 'st_orders'").await.unwrap();
    assert_eq!(exact, ["st_orders"]);
    let none: Vec<String> = c.query("SHOW TABLES LIKE 'nope'").await.unwrap();
    assert!(none.is_empty());
    let case: Vec<String> = c.query("SHOW TABLES LIKE 'mixed_case'").await.unwrap();
    assert!(case.is_empty(), "table names are case-sensitive");
    let pattern: Vec<String> = c.query("SHOW TABLES LIKE 'st_v%'").await.unwrap();
    assert_eq!(pattern, ["st_view"]);
    let filtered: Vec<String> = c
        .query("SHOW TABLES WHERE Tables_in_elyra LIKE '%line%'")
        .await
        .unwrap();
    assert_eq!(filtered, ["st_order_lines"]);

    let full: Vec<(String, String)> = c.query("SHOW FULL TABLES").await.unwrap();
    assert!(full.contains(&("st_orders".into(), "BASE TABLE".into())));
    assert!(full.contains(&("st_view".into(), "VIEW".into())));
    let views: Vec<(String, String)> = c
        .query("SHOW FULL TABLES WHERE Table_type = 'VIEW'")
        .await
        .unwrap();
    assert_eq!(views, [("st_view".to_string(), "VIEW".to_string())]);

    // The column header names the pattern, as MySQL's does.
    let result = c.query_iter("SHOW TABLES LIKE 'st%'").await.unwrap();
    let header = result.columns().unwrap()[0].name_str().into_owned();
    drop(result);
    assert_eq!(header, "Tables_in_elyra (st%)");
}

/// A search escaping its input the way Laravel does (`addcslashes($term,
/// '%_')`) finds only the literal underscore or percent sign, over the text
/// protocol and a native prepared statement alike.
#[tokio::test]
async fn escaped_like_searches_match_literally_over_the_wire() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE products (name VARCHAR(30))",
        "INSERT INTO products VALUES ('top_seller'), ('topXseller'), ('50% off'), ('500 off')",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let text: Vec<String> = c
        .query(r"SELECT name FROM products WHERE name LIKE '%p\_s%' ORDER BY name")
        .await
        .unwrap();
    assert_eq!(text, ["top_seller"]);
    // The parameter carries the backslash; the server quotes it into SQL.
    for (pattern, want) in [(r"%p\_s%", "top_seller"), (r"%0\%%", "50% off")] {
        let found: Vec<String> = c
            .exec("SELECT name FROM products WHERE name LIKE ?", (pattern,))
            .await
            .unwrap();
        assert_eq!(found, [want], "{pattern}");
    }
}

/// Read every result set of a CALL: (columns, rows as text) for each SELECT,
/// in order.
async fn call_sets(
    mut result: mysql_async::QueryResult<'_, '_, mysql_async::TextProtocol>,
) -> Vec<(Vec<String>, Vec<Vec<String>>)> {
    let text = |v: mysql_async::Value| match v {
        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
        mysql_async::Value::Int(i) => i.to_string(),
        mysql_async::Value::NULL => "NULL".into(),
        other => format!("{other:?}"),
    };
    let mut sets = Vec::new();
    while !result.is_empty() {
        let names: Vec<String> = result
            .columns()
            .map(|cols| cols.iter().map(|c| c.name_str().into_owned()).collect())
            .unwrap_or_default();
        let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
        if !names.is_empty() {
            sets.push((
                names,
                rows.into_iter()
                    .map(|r| r.unwrap().into_iter().map(text).collect())
                    .collect(),
            ));
        }
    }
    sets
}

fn set(name: &str, rows: &[&str]) -> (Vec<String>, Vec<Vec<String>>) {
    (
        vec![name.to_string()],
        rows.iter().map(|r| vec![r.to_string()]).collect(),
    )
}

/// `CALL` sends every SELECT the procedure runs as its own result set, then
/// its OK, as MySQL does -- nested CALLs and loops included. It used to send
/// only an OK: the rows were run and dropped. Text and binary protocols both.
#[tokio::test]
async fn call_returns_each_select_as_a_result_set() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE ct (id INT PRIMARY KEY, v INT)",
        "INSERT INTO ct VALUES (1, 10), (2, 20)",
        "CREATE PROCEDURE c_two() BEGIN SELECT COUNT(*) AS n FROM ct; \
           SELECT v FROM ct WHERE id = 2; END",
        "CREATE PROCEDURE c_mixed() BEGIN DECLARE x INT DEFAULT 0; SELECT 'a' AS s; \
           SET x = 5; INSERT INTO ct VALUES (3, 30); SELECT x AS x; \
           DELETE FROM ct WHERE id = 3; END",
        "CREATE PROCEDURE c_args(IN p INT) BEGIN SELECT v FROM ct WHERE id = p; END",
        "CREATE PROCEDURE c_nested() BEGIN SELECT 'outer' AS w; CALL c_two(); END",
        "CREATE PROCEDURE c_loop() BEGIN DECLARE i INT DEFAULT 0; \
           WHILE i < 3 DO SELECT i; SET i = i + 1; END WHILE; END",
        "CREATE PROCEDURE c_none() BEGIN UPDATE ct SET v = v + 0 WHERE id = 1; END",
    ] {
        c.query_drop(sql).await.unwrap();
    }

    let sets = call_sets(c.query_iter("CALL c_two()").await.unwrap()).await;
    assert_eq!(sets, [set("n", &["2"]), set("v", &["20"])]);
    let sets = call_sets(c.query_iter("CALL c_mixed()").await.unwrap()).await;
    assert_eq!(sets, [set("s", &["a"]), set("x", &["5"])]);
    let sets = call_sets(c.query_iter("CALL c_args(2)").await.unwrap()).await;
    assert_eq!(sets, [set("v", &["20"])]);
    let sets = call_sets(c.query_iter("CALL c_nested()").await.unwrap()).await;
    assert_eq!(
        sets,
        [set("w", &["outer"]), set("n", &["2"]), set("v", &["20"])]
    );
    // A bare local keeps its name, as in MySQL.
    let sets = call_sets(c.query_iter("CALL c_loop()").await.unwrap()).await;
    assert_eq!(sets, [set("i", &["0"]), set("i", &["1"]), set("i", &["2"])]);
    // No SELECT: just the OK, as before.
    assert!(call_sets(c.query_iter("CALL c_none()").await.unwrap())
        .await
        .is_empty());

    // The binary protocol (a prepared CALL), as sqlx and exec_* send it.
    let mut result = c.exec_iter("CALL c_args(?)", (1,)).await.unwrap();
    let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
    let values: Vec<Option<i64>> = rows.into_iter().map(|r| r.get(0)).collect();
    assert_eq!(values, [Some(10)]);
    while !result.is_empty() {
        let _: Vec<mysql_async::Row> = result.collect().await.unwrap();
    }
    drop(result);
    let rows: Vec<(i64,)> = c.exec("CALL c_two()", ()).await.unwrap();
    assert_eq!(rows, [(2,)]);

    // The connection is in a clean state afterwards.
    let n: Option<i64> = c.query_first("SELECT COUNT(*) FROM ct").await.unwrap();
    assert_eq!(n, Some(2));
}

/// Privilege checks read through a cache; every change must still take effect
/// on the very next statement of a connection that has been reading all along
/// (and so has the old answer cached): a global revoke and re-grant, a role
/// activated and taken away, and a table grant.
#[tokio::test]
async fn privilege_changes_apply_to_the_next_statement_of_a_reading_connection() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE TABLE cached_grants (id INT PRIMARY KEY)",
        "INSERT INTO cached_grants VALUES (1)",
        "CREATE USER cache_reader IDENTIFIED BY 'passw0rd'",
        "GRANT SELECT ON *.* TO cache_reader",
    ] {
        root.query_drop(sql).await.unwrap();
    }
    let mut reader = srv.conn_as("cache_reader", "passw0rd").await;
    let read = "SELECT id FROM cached_grants";
    for _ in 0..3 {
        reader.query_drop(read).await.unwrap();
    }

    root.query_drop("REVOKE SELECT ON *.* FROM cache_reader")
        .await
        .unwrap();
    assert!(reader.query_drop(read).await.is_err(), "revoke not applied");
    root.query_drop("GRANT SELECT ON *.* TO cache_reader")
        .await
        .unwrap();
    reader.query_drop(read).await.unwrap();

    // Through a role.
    root.query_drop("REVOKE SELECT ON *.* FROM cache_reader")
        .await
        .unwrap();
    assert!(reader.query_drop(read).await.is_err());
    for sql in [
        "CREATE ROLE cache_readers",
        "GRANT SELECT ON *.* TO cache_readers",
        "GRANT cache_readers TO cache_reader",
    ] {
        root.query_drop(sql).await.unwrap();
    }
    // A role granted while connected is not active until SET ROLE, as in
    // MySQL; the role's own privileges then count at once.
    assert!(
        reader.query_drop(read).await.is_err(),
        "a role granted after login counted before SET ROLE"
    );
    reader.query_drop("SET ROLE ALL").await.unwrap();
    reader.query_drop(read).await.unwrap();
    root.query_drop("REVOKE cache_readers FROM cache_reader")
        .await
        .unwrap();
    assert!(
        reader.query_drop(read).await.is_err(),
        "role revoke not applied"
    );

    // A table grant for a write.
    let write = "INSERT INTO cached_grants VALUES (2)";
    assert!(reader.query_drop(write).await.is_err());
    root.query_drop("GRANT SELECT, INSERT ON cached_grants TO cache_reader")
        .await
        .unwrap();
    reader.query_drop(write).await.unwrap();
    root.query_drop("REVOKE INSERT ON cached_grants FROM cache_reader")
        .await
        .unwrap();
    assert!(reader
        .query_drop("INSERT INTO cached_grants VALUES (3)")
        .await
        .is_err());
}

/// Privileges as MySQL 8.4 has them (the same matrix was run against it): a new
/// account reads nothing until granted; `SELECT` on a table reads that table
/// only; column grants read those columns only; `INSERT` alone does not read;
/// `SELECT` on a table and column grants on it add up; a table grant still reads
/// after the global `SELECT` is revoked. Statements that touch no table work.
#[tokio::test]
async fn new_accounts_have_mysql_privileges() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE TABLE mp_t (id INT PRIMARY KEY, pub TEXT, sec TEXT)",
        "INSERT INTO mp_t VALUES (1, 'p', 's')",
        "CREATE TABLE mp_o (id INT PRIMARY KEY)",
        "INSERT INTO mp_o VALUES (1)",
    ] {
        root.query_drop(sql).await.unwrap();
    }
    let probes = [
        "SELECT pub FROM mp_t",
        "SELECT sec FROM mp_t",
        "SELECT * FROM mp_t",
        "SELECT id FROM mp_o",
        "INSERT INTO mp_t VALUES (9, 'x', 'y')",
    ];
    // (user, grants, which probes succeed)
    let cases: [(&str, &[&str], [bool; 5]); 7] = [
        ("mp_fresh", &[], [false, false, false, false, false]),
        (
            "mp_table",
            &["GRANT SELECT ON mp_t TO mp_table"],
            [true, true, true, false, false],
        ),
        (
            "mp_cols",
            &["GRANT SELECT (pub) ON mp_t TO mp_cols"],
            [true, false, false, false, false],
        ),
        (
            "mp_insert",
            &["GRANT INSERT ON mp_t TO mp_insert"],
            [false, false, false, false, true],
        ),
        (
            "mp_both",
            &[
                "GRANT SELECT (pub) ON mp_t TO mp_both",
                "GRANT SELECT ON mp_t TO mp_both",
            ],
            [true, true, true, false, false],
        ),
        (
            "mp_revoked",
            &[
                "GRANT SELECT ON *.* TO mp_revoked",
                "REVOKE SELECT ON *.* FROM mp_revoked",
                "GRANT SELECT ON mp_t TO mp_revoked",
            ],
            [true, true, true, false, false],
        ),
        (
            "mp_global",
            &["GRANT SELECT ON *.* TO mp_global"],
            [true, true, true, true, false],
        ),
    ];
    for (user, grants, expect) in cases {
        root.query_drop(format!("CREATE USER {user} IDENTIFIED BY 'passw0rd'"))
            .await
            .unwrap();
        for g in grants {
            root.query_drop(*g).await.unwrap();
        }
        let mut c = srv.conn_as(user, "passw0rd").await;
        for (sql, want) in probes.iter().zip(expect) {
            let got = c.query_drop(*sql).await.is_ok();
            assert_eq!(got, want, "{user}: {sql}");
            if got && sql.starts_with("INSERT") {
                root.query_drop("DELETE FROM mp_t WHERE id = 9")
                    .await
                    .unwrap();
            }
        }
        // No table: always allowed, including a CTE.
        let one: Option<i64> = c.query_first("SELECT 1").await.unwrap();
        assert_eq!(one, Some(1));
        let x: Option<i64> = c
            .query_first("WITH c AS (SELECT 2 AS x) SELECT x FROM c")
            .await
            .unwrap();
        assert_eq!(x, Some(2), "{user}: CTE");
    }
}

/// A column grant is checked on every table a statement reads, not only on a
/// top-level SELECT: a set operation, the source of an INSERT ... SELECT, the
/// subqueries of an UPDATE or DELETE, and an UPDATE or upsert that copies a
/// column inside the restricted table all read it. Each of the first four
/// returned or copied the ungranted column before.
#[tokio::test]
async fn column_grants_hold_in_every_statement_that_reads() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE TABLE reads_vault (id INT PRIMARY KEY, pub TEXT, sec TEXT)",
        "INSERT INTO reads_vault VALUES (1, 'p', 'classified')",
        "CREATE TABLE reads_mine (id INT PRIMARY KEY, v TEXT)",
        "CREATE USER reads_lim IDENTIFIED BY 'passw0rd'",
        "GRANT SELECT(pub) ON reads_vault TO reads_lim",
        "GRANT INSERT, UPDATE ON reads_vault TO reads_lim",
        "GRANT SELECT, INSERT, UPDATE, DELETE ON reads_mine TO reads_lim",
    ] {
        root.query_drop(sql).await.unwrap();
    }
    let mut lim = srv.conn_as("reads_lim", "passw0rd").await;
    let public: Option<String> = lim
        .query_first("SELECT pub FROM reads_vault")
        .await
        .unwrap();
    assert_eq!(public.as_deref(), Some("p"));
    for sql in [
        "SELECT sec FROM reads_vault UNION SELECT 'x'",
        "SELECT 'x' UNION ALL SELECT sec FROM reads_vault",
        "INSERT INTO reads_mine SELECT id, sec FROM reads_vault",
        "INSERT INTO reads_mine (id, v) SELECT 5, (SELECT sec FROM reads_vault WHERE id = 1)",
        "UPDATE reads_mine SET v = 'x' WHERE id IN (SELECT id FROM reads_vault WHERE sec LIKE 'c%')",
        "DELETE FROM reads_mine WHERE v IN (SELECT sec FROM reads_vault)",
        "UPDATE reads_vault SET pub = sec",
        "INSERT INTO reads_vault (id, pub) VALUES (1, 'x') ON DUPLICATE KEY UPDATE pub = sec",
    ] {
        assert!(lim.query_drop(sql).await.is_err(), "allowed: {sql}");
    }
    // Nothing reached the user's own table or the public column.
    let copied: Vec<String> = lim.query("SELECT v FROM reads_mine").await.unwrap();
    assert!(copied.is_empty(), "{copied:?}");
    let public: Vec<String> = lim.query("SELECT pub FROM reads_vault").await.unwrap();
    assert_eq!(public, ["p"]);
    // The user's own table works as before.
    for sql in [
        "INSERT INTO reads_mine VALUES (7, 'plain')",
        "UPDATE reads_mine SET v = 'y' WHERE id = 7",
        "DELETE FROM reads_mine WHERE id = 7",
    ] {
        lim.query_drop(sql).await.unwrap();
    }
}

#[tokio::test]
async fn derived_table_cannot_bypass_column_grants() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    root.query_drop("CREATE TABLE derived_vault (public TEXT, secret TEXT)")
        .await
        .unwrap();
    root.query_drop("INSERT INTO derived_vault VALUES ('hello', 'classified')")
        .await
        .unwrap();
    root.query_drop("CREATE USER derived_limited IDENTIFIED BY 'passw0rd'")
        .await
        .unwrap();
    root.query_drop("GRANT SELECT(public) ON derived_vault TO derived_limited")
        .await
        .unwrap();

    let mut limited = srv.conn_as("derived_limited", "passw0rd").await;
    assert!(limited
        .query_drop("SELECT secret FROM derived_vault")
        .await
        .is_err());
    assert!(
        limited
            .query_drop(
                "SELECT secret FROM (SELECT secret FROM derived_vault) AS nested_derived_vault",
            )
            .await
            .is_err()
    );
    assert!(limited
        .query_drop("SELECT (SELECT secret FROM derived_vault)")
        .await
        .is_err());
    assert!(limited
        .query_drop("WITH nested AS (SELECT secret FROM derived_vault) SELECT secret FROM nested")
        .await
        .is_err());
}

// Connections are capped server-wide (MySQL's max_connections), so a slot MUST be
// returned when a connection ends. Cycling through far more connections than the
// 151 default would start failing with error 1040 partway through if the permit
// leaked on disconnect.
#[tokio::test]
async fn connection_slots_are_reclaimed_on_disconnect() {
    let srv = TestServer::start().await;
    for i in 0..500u32 {
        let mut c = srv.conn().await;
        let got: Option<u32> = c
            .query_first("SELECT 1")
            .await
            .unwrap_or_else(|e| panic!("connection {i} failed (slot leak?): {e}"));
        assert_eq!(got, Some(1));
        drop(c);
    }
}

// REGEXP follows the operand's collation, as MySQL does: case-insensitive under
// the default collation, case-sensitive for a `_bin` column. All expectations
// below were verified against real MySQL 8.4.
#[tokio::test]
async fn regexp_case_sensitivity_follows_collation() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE cs (s VARCHAR(20), sb VARCHAR(20) COLLATE utf8mb4_bin)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO cs VALUES ('Hello','Hello')")
        .await
        .unwrap();

    for (sql, want) in [
        // Default collation is case-insensitive.
        ("SELECT 'Hello' REGEXP 'h'", 1i64),
        ("SELECT 'hello' REGEXP 'H'", 1),
        ("SELECT 'Hello' RLIKE 'ELL'", 1),
        ("SELECT 'Hello' NOT REGEXP 'h'", 0),
        ("SELECT s REGEXP 'h' FROM cs", 1),
        // An inline flag still overrides the collation default.
        ("SELECT 'Hello' REGEXP '(?-i)h'", 0),
        // A _bin operand is case-sensitive.
        ("SELECT sb REGEXP 'h' FROM cs", 0),
        ("SELECT sb REGEXP 'H' FROM cs", 1),
    ] {
        let got: Option<i64> = c.query_first(sql).await.unwrap();
        assert_eq!(got, Some(want), "{sql}");
    }

    // The scalar regex functions use MySQL's default (case-insensitive) too.
    let got: Option<String> = c
        .query_first("SELECT REGEXP_REPLACE('a1B2','[b]','x')")
        .await
        .unwrap();
    assert_eq!(got.as_deref(), Some("a1x2"));
    let got: Option<String> = c
        .query_first("SELECT REGEXP_SUBSTR('ABC','b')")
        .await
        .unwrap();
    assert_eq!(got.as_deref(), Some("B"));
}

// A CPU-heavy query must not monopolise a runtime worker: the server has to keep
// serving other sessions while one grinds away, with no query timeout configured.
// This is the property that keeps the listener responsive under load.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn heavy_query_does_not_block_other_sessions() {
    let srv = TestServer::start().await;
    let mut setup = srv.conn().await;
    setup
        .query_drop("CREATE TABLE h (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    for i in 1..=250 {
        setup
            .query_drop(format!("INSERT INTO h VALUES ({i}, {})", i % 3))
            .await
            .unwrap();
    }

    // Saturate both workers with a materialising join that takes real CPU time.
    let mut hogs = Vec::new();
    for _ in 0..2 {
        let mut c = srv.conn().await;
        hogs.push(tokio::spawn(async move {
            let _: Result<Option<i64>, _> = c
                .query_first("SELECT COUNT(*) FROM h a, h b, h c WHERE a.v = b.v AND b.v = c.v")
                .await;
        }));
    }
    // Give them time to get going.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // A different session must still be served promptly.
    let mut probe = srv.conn().await;
    let started = std::time::Instant::now();
    let got: Option<i64> = probe.query_first("SELECT COUNT(*) FROM h").await.unwrap();
    let waited = started.elapsed();
    assert_eq!(got, Some(250));
    assert!(
        waited < std::time::Duration::from_secs(10),
        "a concurrent session waited {waited:?} behind CPU-heavy queries"
    );
    // The hogs have served their purpose; abort rather than wait them out.
    for h in hogs {
        h.abort();
    }
}

// Two correctness bugs that shipped in 1.4.12, both in the join paths.
//
// 1. The hash-join key was a collation key pushed through `from_utf8_lossy`, so
//    every byte that is not valid UTF-8 became U+FFFD and unrelated values
//    collided. Every integer in 128..255 hashed to one key, so a 1:1 join on those
//    ids returned their cartesian product.
// 2. `SpillAgg::finalize` finalised all 256 spill partitions including the empty
//    ones, and for an aggregate with **no GROUP BY** finalising an empty group set
//    legitimately means "zero rows in, one row out" — so 256 bogus zero rows were
//    appended after the real result.
//
// Expectations verified against real MySQL 8.4.
#[tokio::test]
async fn join_results_are_exact_across_the_byte_boundary() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE jl (id INT PRIMARY KEY, g INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE jr (id INT PRIMARY KEY, g INT)")
        .await
        .unwrap();
    // Spans 128..255, where the key encoding used to collapse.
    for i in 1..=400 {
        c.query_drop(format!("INSERT INTO jl VALUES ({i}, {})", i % 8))
            .await
            .unwrap();
        c.query_drop(format!("INSERT INTO jr VALUES ({i}, {})", i % 8))
            .await
            .unwrap();
    }

    // A 1:1 join on the primary key must return exactly one row per key, and a
    // bare aggregate over it exactly one row.
    let rows: Vec<i64> = c
        .query("SELECT COUNT(*) FROM jl a JOIN jr b ON a.id = b.id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![400],
        "bare aggregate over a join must be one row"
    );

    // No pair may mismatch: a collision would produce a.id <> b.id pairs.
    let rows: Vec<i64> = c
        .query("SELECT COUNT(*) FROM jl a JOIN jr b ON a.id = b.id WHERE a.id <> b.id")
        .await
        .unwrap();
    assert_eq!(rows, vec![0], "join keys must not collide");

    // Only the ids that used to collide.
    let rows: Vec<i64> = c
        .query("SELECT COUNT(*) FROM jl a JOIN jr b ON a.id = b.id WHERE a.id BETWEEN 128 AND 255")
        .await
        .unwrap();
    assert_eq!(rows, vec![128]);

    // Other aggregate shapes over a join: still exactly one row each.
    let rows: Vec<(i64, i64, i64)> = c
        .query("SELECT MIN(a.id), MAX(a.id), SUM(a.id) FROM jl a JOIN jr b ON a.id = b.id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 400, 80200)]);

    // An empty join still yields the single zero row.
    let rows: Vec<i64> = c
        .query("SELECT COUNT(*) FROM jl a JOIN jr b ON a.id = b.id WHERE a.id < 0")
        .await
        .unwrap();
    assert_eq!(rows, vec![0]);

    // GROUP BY over a join was already correct; keep it pinned.
    let rows: Vec<(i64, i64)> = c
        .query("SELECT a.g, COUNT(*) FROM jl a JOIN jr b ON a.id = b.id GROUP BY a.g ORDER BY a.g")
        .await
        .unwrap();
    assert_eq!(rows.len(), 8);
    assert_eq!(rows.iter().map(|(_, n)| n).sum::<i64>(), 400);
}

// Cross joins stream, so their product is never buffered: the shape that once grew
// the process to 97 GB now runs in flat memory. The shapes that still materialise
// remain bounded by the row/byte ceilings, which this also keeps covered.
#[tokio::test]
async fn cross_join_streams_and_materialising_shapes_stay_bounded() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE jb (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    // Small enough that the full product is quick, large enough to be a real product
    // (120^3 = 1.7M combinations).
    for i in 1..=120 {
        c.query_drop(format!("INSERT INTO jb VALUES ({i}, {})", i % 4))
            .await
            .unwrap();
    }

    // An ordinary selective join is unaffected.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM jb a JOIN jb b ON a.id = b.id")
        .await
        .unwrap();
    assert_eq!(got, Some(120));

    // A three-way comma cross join with a residual predicate: previously refused by
    // the row cap (or fatal before that), now streamed and exact.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM jb a, jb b, jb c WHERE a.v + b.v + c.v >= 0")
        .await
        .unwrap();
    assert_eq!(got, Some(120 * 120 * 120));

    // Aggregates, GROUP BY and ORDER BY over a streamed cross join.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM jb a, jb b WHERE a.v = 1 AND b.v = 2")
        .await
        .unwrap();
    assert_eq!(got, Some(30 * 30));
    let rows: Vec<(i64, i64)> = c
        .query("SELECT a.v, COUNT(*) FROM jb a, jb b GROUP BY a.v ORDER BY a.v")
        .await
        .unwrap();
    assert_eq!(rows, vec![(0, 3600), (1, 3600), (2, 3600), (3, 3600)]);
    let rows: Vec<(i64, i64)> = c
        .query("SELECT a.id, b.id FROM jb a, jb b WHERE a.v = 0 AND b.v = 1 ORDER BY a.id DESC, b.id LIMIT 3")
        .await
        .unwrap();
    assert_eq!(rows, vec![(120, 1), (120, 5), (120, 9)]);

    // A non-equi join under an aggregate now streams too (ESQL-39), so it is
    // answered rather than refused -- exactly like the comma cross join above,
    // which it is a filtered form of.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM jb a JOIN jb b ON a.v < b.v")
        .await
        .unwrap();
    // v cycles 1,2,3,0 over ids 1..120, so each value has 30 rows.
    let by_v = 30i64;
    let expect = by_v * by_v * (3 + 2 + 1); // 0<1,2,3; 1<2,3; 2<3
    assert_eq!(got, Some(expect));

    // An equality plus an extra condition keeps the hash key and applies the rest
    // as a residual: same answer as the equality alone would give, filtered.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM jb a JOIN jb b ON a.id = b.id AND a.v > 1")
        .await
        .unwrap();
    assert_eq!(got, Some(60));

    // A LEFT join's residual is an ON condition, not a filter: rows it rejects
    // are unmatched, so the left row survives with NULLs.
    let rows: Vec<(i64, Option<i64>)> = c
        .query("SELECT a.id, b.id FROM jb a LEFT JOIN jb b ON a.id = b.id AND a.v > 1 ORDER BY a.id LIMIT 4")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, None), (2, Some(2)), (3, Some(3)), (4, None)]);

    // Shapes that still materialise keep the ceilings: a plain (non-aggregated,
    // unordered) non-equi join has no streaming consumer, so the cap path stays
    // covered.
    let err = c
        .query_drop("SELECT a.id, b.id FROM jb a JOIN jb b ON a.v < b.v JOIN jb c ON a.v < c.v JOIN jb d ON a.v < d.v JOIN jb e ON a.v < e.v")
        .await;
    if let Err(e) = err {
        let msg = e.to_string();
        assert!(
            msg.contains("ELYRASQL_JOIN_MAX_ROWS") || msg.contains("ELYRASQL_JOIN_MAX_BYTES"),
            "a refused materialising join should name a tunable limit, got: {msg}"
        );
    }

    // The session stays usable either way.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM jb a JOIN jb b ON a.id = b.id")
        .await
        .unwrap();
    assert_eq!(got, Some(120));
}

/// Non-equi join results must match MySQL for every operator, including NULL
/// handling, LEFT JOIN extensions, and the path that hits `combine`'s nested
/// loop (the materialising path — no aggregate, no ORDER BY LIMIT).
/// Expectations verified against MySQL 8.4.
#[tokio::test]
async fn non_equi_join_results_match_mysql() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    // Left: (1,1), (2,2), (3,3), (4,NULL), (5,1)
    // Right: (1,2), (2,3), (3,1), (4,NULL), (5,1)
    c.query_drop("CREATE TABLE ln (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE rn (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO ln VALUES (1,1),(2,2),(3,3),(4,NULL),(5,1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO rn VALUES (1,2),(2,3),(3,1),(4,NULL),(5,1)")
        .await
        .unwrap();

    // All queries omit ORDER BY so they route through the materialising path
    // (join_select → combine) which exercises the CrossComparison fast path.
    // Sort the returned rows for deterministic assertions.

    // --- a.v < b.v (INNER) ---
    let mut rows: Vec<(i64, i64)> = c
        .query("SELECT a.id, b.id FROM ln a JOIN rn b ON a.v < b.v")
        .await
        .unwrap();
    rows.sort();
    assert_eq!(rows, vec![(1, 1), (1, 2), (2, 2), (5, 1), (5, 2)]);

    // --- a.v > b.v ---
    let mut rows: Vec<(i64, i64)> = c
        .query("SELECT a.id, b.id FROM ln a JOIN rn b ON a.v > b.v")
        .await
        .unwrap();
    rows.sort();
    assert_eq!(rows, vec![(2, 3), (2, 5), (3, 1), (3, 3), (3, 5)]);

    // --- a.v <= b.v (includes equality) ---
    let mut rows: Vec<(i64, i64)> = c
        .query("SELECT a.id, b.id FROM ln a JOIN rn b ON a.v <= b.v")
        .await
        .unwrap();
    rows.sort();
    assert_eq!(
        rows,
        vec![
            (1, 1),
            (1, 2),
            (1, 3),
            (1, 5),
            (2, 1),
            (2, 2),
            (3, 2),
            (5, 1),
            (5, 2),
            (5, 3),
            (5, 5)
        ]
    );

    // --- a.v = b.v ---
    let mut rows: Vec<(i64, i64)> = c
        .query("SELECT a.id, b.id FROM ln a JOIN rn b ON a.v = b.v")
        .await
        .unwrap();
    rows.sort();
    assert_eq!(rows, vec![(1, 3), (1, 5), (2, 1), (3, 2), (5, 3), (5, 5)]);

    // --- a.v != b.v ---
    let mut rows: Vec<(i64, i64)> = c
        .query("SELECT a.id, b.id FROM ln a JOIN rn b ON a.v != b.v")
        .await
        .unwrap();
    rows.sort();
    assert_eq!(
        rows,
        vec![
            (1, 1),
            (1, 2),
            (2, 2),
            (2, 3),
            (2, 5),
            (3, 1),
            (3, 3),
            (3, 5),
            (5, 1),
            (5, 2)
        ]
    );
    // NULL right (b.id=4) must not appear.
    assert!(!rows.iter().any(|(_, b)| *b == 4));
    // NULL left (a.id=4) must not appear.
    assert!(!rows.iter().any(|(a, _)| *a == 4));

    // --- LEFT JOIN non-equi: unmatched left rows get NULL right ---
    let mut rows: Vec<(i64, Option<i64>)> = c
        .query("SELECT a.id, b.id FROM ln a LEFT JOIN rn b ON a.v > 1 AND a.v < b.v")
        .await
        .unwrap();
    rows.sort_by_key(|(a, _)| *a);
    assert_eq!(
        rows,
        vec![(1, None), (2, Some(2)), (3, None), (4, None), (5, None)]
    );

    // --- LEFT JOIN with impossible condition (all unmatched) ---
    let mut rows: Vec<(i64, Option<i64>)> = c
        .query("SELECT a.id, b.id FROM ln a LEFT JOIN rn b ON a.v = 999")
        .await
        .unwrap();
    rows.sort_by_key(|(a, _)| *a);
    assert_eq!(
        rows,
        vec![(1, None), (2, None), (3, None), (4, None), (5, None)]
    );
}

/// A join `ON` whose sides are expressions must be attributed to the right
/// relation. `equi_keys` asked "does this expression reference only left-schema
/// columns?" through a resolver that falls back to matching on the bare column
/// name, so in `ON a.v + b.v = 4` the reference `b.v` matched `a.v` and the whole
/// sum was taken as the *probe key*, with the literal `4` as the partner key --
/// a hash join on a condition that is not an equality between the two sides.
/// The result was silently wrong (2x the rows), not an error. Expectations
/// verified against MySQL 8.4.
#[tokio::test]
async fn join_on_expression_is_attributed_to_the_right_side() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE ja (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE jb2 (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    for i in 1..=40 {
        c.query_drop(format!("INSERT INTO ja VALUES ({i}, {})", i % 4))
            .await
            .unwrap();
        c.query_drop(format!("INSERT INTO jb2 VALUES ({i}, {})", i % 4))
            .await
            .unwrap();
    }

    // 10 rows per v on each side. a.v + b.v = 4 holds for (1,3), (2,2), (3,1)
    // -> 3 x 100 = 300.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM ja a JOIN jb2 b ON a.v + b.v = 4")
        .await
        .unwrap();
    assert_eq!(got, Some(300), "ON expression spanning both sides");

    // a.id + b.id = 41 holds for id = 1..40 paired with 40..1 -> 40.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM ja a JOIN jb2 b ON a.id + b.id = 41")
        .await
        .unwrap();
    assert_eq!(got, Some(40));

    // The same shape under LEFT: every left row matches something here, and the
    // count must not double.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM ja a LEFT JOIN jb2 b ON a.v + b.v = 4")
        .await
        .unwrap();
    assert_eq!(got, Some(310), "10 unmatched left rows (v = 0) + 300");

    // Ordinary equi joins, including an expression on one side only, are
    // unaffected -- the attribution must not become too strict either.
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM ja a JOIN jb2 b ON a.id = b.id")
        .await
        .unwrap();
    assert_eq!(got, Some(40));
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM ja a JOIN jb2 b ON a.id = b.id + 0")
        .await
        .unwrap();
    assert_eq!(got, Some(40));
    let got: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM ja a JOIN jb2 b ON a.v = b.v")
        .await
        .unwrap();
    assert_eq!(got, Some(400));
}

// DISTINCT aggregates must not be split across parallel scan workers: partial
// results merge additively, so a value seen by two workers was counted twice.
// COUNT(DISTINCT x) came out as `workers x` the right answer -- machine-dependent
// wrong results. Expectations verified against real MySQL 8.4.
#[tokio::test]
async fn distinct_aggregates_are_exact_at_scale() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE da (k INT PRIMARY KEY, g INT, s VARCHAR(10))")
        .await
        .unwrap();
    // Large enough to trigger the parallel aggregation paths.
    for lo in (1..=20_000).step_by(1000) {
        let vals: Vec<String> = (lo..lo + 1000)
            .map(|i| format!("({i},{},'w{}')", i % 8, i % 8))
            .collect();
        c.query_drop(format!("INSERT INTO da VALUES {}", vals.join(",")))
            .await
            .unwrap();
    }
    let n: Option<i64> = c
        .query_first("SELECT COUNT(DISTINCT g) FROM da")
        .await
        .unwrap();
    assert_eq!(
        n,
        Some(8),
        "COUNT(DISTINCT) must not scale with worker count"
    );
    let n: Option<i64> = c
        .query_first("SELECT SUM(DISTINCT g) FROM da")
        .await
        .unwrap();
    assert_eq!(n, Some(28), "SUM(DISTINCT) must not double-count");
    let n: Option<i64> = c
        .query_first("SELECT COUNT(DISTINCT s) FROM da")
        .await
        .unwrap();
    assert_eq!(n, Some(8));
    // AVG(DISTINCT) looked correct even when broken (both halves of the ratio were
    // inflated equally), so it is pinned too.
    let v: Option<f64> = c
        .query_first("SELECT AVG(DISTINCT g) FROM da")
        .await
        .unwrap();
    assert_eq!(v, Some(3.5));
    // Grouped DISTINCT and the plain aggregates must stay correct.
    let rows: Vec<(i64, i64)> = c
        .query("SELECT g, COUNT(DISTINCT s) FROM da GROUP BY g ORDER BY g")
        .await
        .unwrap();
    assert_eq!(rows.len(), 8);
    assert!(rows.iter().all(|&(_, n)| n == 1));
    let n: Option<i64> = c.query_first("SELECT COUNT(*) FROM da").await.unwrap();
    assert_eq!(n, Some(20_000));

    // Many distinct values spanning the 128..255 byte range: the distinct set used
    // to be keyed on a lossily UTF-8-converted collation key, so those values
    // collided and COUNT(DISTINCT) *under*-counted (258 of 500) - the opposite error
    // to the worker-count inflation above, and the two masked each other.
    c.query_drop("CREATE TABLE dw (k INT PRIMARY KEY, w INT)")
        .await
        .unwrap();
    for lo in (1..=20_000).step_by(1000) {
        let vals: Vec<String> = (lo..lo + 1000)
            .map(|i| format!("({i},{})", i % 500))
            .collect();
        c.query_drop(format!("INSERT INTO dw VALUES {}", vals.join(",")))
            .await
            .unwrap();
    }
    let n: Option<i64> = c
        .query_first("SELECT COUNT(DISTINCT w) FROM dw")
        .await
        .unwrap();
    assert_eq!(
        n,
        Some(500),
        "distinct keys must not collide across byte values"
    );
    let n: Option<i64> = c
        .query_first("SELECT SUM(DISTINCT w) FROM dw")
        .await
        .unwrap();
    assert_eq!(n, Some((0..500).sum::<i64>()));
    // Cross-check against an independent path that computes the same thing.
    let n: Option<i64> = c
        .query_first("SELECT COUNT(*) FROM (SELECT DISTINCT w FROM dw) x")
        .await
        .unwrap();
    assert_eq!(n, Some(500));
}

// Functions that return an integer must be typed as one even when their argument
// is an aggregate: `LENGTH(GROUP_CONCAT(s))` used to reach the client as the
// string "23" rather than the number 23.
#[tokio::test]
async fn integer_functions_over_aggregates_keep_their_type() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE it (k INT PRIMARY KEY, s VARCHAR(10))")
        .await
        .unwrap();
    for i in 1..=50 {
        c.query_drop(format!("INSERT INTO it VALUES ({i}, 'w{}')", i % 8))
            .await
            .unwrap();
    }
    // Decoding into i64 only succeeds if the column is typed as an integer.
    let n: Option<i64> = c
        .query_first("SELECT LENGTH(MAX(s)) FROM it")
        .await
        .unwrap();
    assert_eq!(n, Some(2));
    let n: Option<i64> = c
        .query_first("SELECT CHAR_LENGTH(MAX(s)) FROM it")
        .await
        .unwrap();
    assert_eq!(n, Some(2));
    let n: Option<i64> = c.query_first("SELECT ASCII(MAX(s)) FROM it").await.unwrap();
    assert_eq!(n, Some(119));
    let n: Option<i64> = c
        .query_first("SELECT LENGTH(MAX(s)) + 1 FROM it")
        .await
        .unwrap();
    assert_eq!(n, Some(3));
}

// GROUP_CONCAT must honour its own ORDER BY. It previously parsed the clause and
// ignored it, returning values in scan order. All expectations verified against
// real MySQL 8.4. Note the deliberate use of sort keys that are *not* the
// concatenated column: ordering by the aggregate's own argument would pass even
// when the sort-key columns are never decoded.
#[tokio::test]
async fn group_concat_honours_its_order_by() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE gc (k INT PRIMARY KEY, g INT, s VARCHAR(8), n INT)")
        .await
        .unwrap();
    // s runs counter to k, so scan order and sorted order differ visibly.
    for i in 1..=12 {
        c.query_drop(format!(
            "INSERT INTO gc VALUES ({i}, {}, 'w{}', {})",
            i % 3,
            13 - i,
            i % 4
        ))
        .await
        .unwrap();
    }
    for (sql, want) in [
        (
            "SELECT GROUP_CONCAT(DISTINCT s ORDER BY s) FROM gc",
            "w1,w10,w11,w12,w2,w3,w4,w5,w6,w7,w8,w9",
        ),
        (
            "SELECT GROUP_CONCAT(DISTINCT s ORDER BY s DESC) FROM gc",
            "w9,w8,w7,w6,w5,w4,w3,w2,w12,w11,w10,w1",
        ),
        // Ordering by a column other than the concatenated one.
        (
            "SELECT GROUP_CONCAT(s ORDER BY k) FROM gc",
            "w12,w11,w10,w9,w8,w7,w6,w5,w4,w3,w2,w1",
        ),
        (
            "SELECT GROUP_CONCAT(s ORDER BY k DESC) FROM gc",
            "w1,w2,w3,w4,w5,w6,w7,w8,w9,w10,w11,w12",
        ),
        // Multiple keys, mixed directions, and a custom separator.
        (
            "SELECT GROUP_CONCAT(s ORDER BY n, k DESC) FROM gc",
            "w1,w5,w9,w4,w8,w12,w3,w7,w11,w2,w6,w10",
        ),
        (
            "SELECT GROUP_CONCAT(DISTINCT s ORDER BY s DESC SEPARATOR '|') FROM gc",
            "w9|w8|w7|w6|w5|w4|w3|w2|w12|w11|w10|w1",
        ),
    ] {
        let got: Option<String> = c.query_first(sql).await.unwrap();
        assert_eq!(got.as_deref(), Some(want), "{sql}");
    }
    // Per group, and unordered GROUP_CONCAT still works.
    let rows: Vec<(i64, String)> = c
        .query("SELECT g, GROUP_CONCAT(s ORDER BY k) FROM gc GROUP BY g ORDER BY g")
        .await
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].1, "w10,w7,w4,w1");
    let got: Option<String> = c
        .query_first("SELECT GROUP_CONCAT(s) FROM gc")
        .await
        .unwrap();
    assert_eq!(got.map(|s| s.split(',').count()), Some(12));
}

// Index introspection commonly prepares this information_schema query. The
// GROUP BY path used to declare `NOT non_unique` as text while returning an
// integer, which terminated the binary-protocol connection.
#[tokio::test]
async fn prepared_index_introspection_keeps_not_result_numeric() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE indexed_items (id BIGINT PRIMARY KEY, slug VARCHAR(32), INDEX ix_slug (slug))",
    )
    .await
    .unwrap();

    let mut rows: Vec<(String, String, String, i64)> = c
        .exec(
            "SELECT index_name AS `name`, \
                    GROUP_CONCAT(column_name ORDER BY seq_in_index) AS `columns`, \
                    index_type AS `type`, NOT non_unique AS `unique` \
             FROM information_schema.statistics \
             WHERE table_schema = schema() AND table_name = 'indexed_items' \
             GROUP BY index_name, index_type, non_unique",
            (),
        )
        .await
        .unwrap();
    rows.sort();
    assert_eq!(
        rows,
        vec![
            ("PRIMARY".into(), "id".into(), "BTREE".into(), 1),
            ("ix_slug".into(), "slug".into(), "BTREE".into(), 0),
        ]
    );

    let rows: Vec<(i64, String, String, Option<i64>, String)> = c
        .query(
            "SELECT NON_UNIQUE, INDEX_NAME, COLUMN_NAME, SUB_PART, INDEX_TYPE
             FROM information_schema.STATISTICS
             WHERE TABLE_SCHEMA = 'elyra'
               AND TABLE_NAME = 'indexed_items'
               AND INDEX_NAME = 'ix_slug'
             ORDER BY SEQ_IN_INDEX",
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![(1, "ix_slug".into(), "slug".into(), None, "BTREE".into())]
    );
}

// A secondary-index range must not be used when it matches most of the table: the
// index fetches every matching row by key, which is far dearer per row than a
// sequential decode. The observable contract is correctness (the planner may choose
// either strategy), so this pins the *results* across the selectivity spectrum,
// including right at the fallback threshold.
#[tokio::test]
async fn wide_index_ranges_return_correct_rows() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE ir (id INT PRIMARY KEY, g INT, amt INT)")
        .await
        .unwrap();
    // 20k rows: past the small-table floor, so the budget actually applies.
    for lo in (1..=20_000).step_by(1000) {
        let vals: Vec<String> = (lo..lo + 1000)
            .map(|i| format!("({i},{},{})", i % 100, (i * 7919) % 20000))
            .collect();
        c.query_drop(format!("INSERT INTO ir VALUES {}", vals.join(",")))
            .await
            .unwrap();
    }
    c.query_drop("CREATE INDEX ix_amt ON ir (amt)")
        .await
        .unwrap();
    c.query_drop("CREATE INDEX ix_g ON ir (g)").await.unwrap();

    // Independently computed expectations from the same generator.
    let amt = |i: i64| (i * 7919) % 20000;
    for (sql, want) in [
        // Very selective: the index is used.
        (
            "SELECT COUNT(*) FROM ir WHERE amt > 19900",
            (1..=20_000i64).filter(|&i| amt(i) > 19900).count() as i64,
        ),
        // Around the fallback threshold.
        (
            "SELECT COUNT(*) FROM ir WHERE amt > 18800",
            (1..=20_000i64).filter(|&i| amt(i) > 18800).count() as i64,
        ),
        // Wide: falls back to a scan, and must still be exact.
        (
            "SELECT COUNT(*) FROM ir WHERE amt > 0",
            (1..=20_000i64).filter(|&i| amt(i) > 0).count() as i64,
        ),
        ("SELECT COUNT(*) FROM ir WHERE amt >= 0", 20_000),
        (
            "SELECT COUNT(*) FROM ir WHERE g > 50",
            (1..=20_000i64).filter(|&i| i % 100 > 50).count() as i64,
        ),
        (
            "SELECT COUNT(*) FROM ir WHERE amt BETWEEN 5000 AND 15000",
            (1..=20_000i64)
                .filter(|&i| (5000..=15000).contains(&amt(i)))
                .count() as i64,
        ),
        // A primary-key range is a sequential read and is never diverted.
        ("SELECT COUNT(*) FROM ir WHERE id > 10000", 10_000),
    ] {
        let got: Option<i64> = c.query_first(sql).await.unwrap();
        assert_eq!(got, Some(want), "{sql}");
    }

    // The fallback must also preserve non-COUNT aggregates and row output.
    let got: Option<i64> = c
        .query_first("SELECT SUM(amt) FROM ir WHERE amt > 0")
        .await
        .unwrap();
    let want: i64 = (1..=20_000i64).map(amt).filter(|&a| a > 0).sum();
    assert_eq!(got, Some(want));
    let rows: Vec<i64> = c
        .query("SELECT id FROM ir WHERE amt > 0 ORDER BY id LIMIT 5")
        .await
        .unwrap();
    let want: Vec<i64> = (1..=20_000i64).filter(|&i| amt(i) > 0).take(5).collect();
    assert_eq!(rows, want);
}

#[tokio::test]
async fn composite_index_prefix_ranges_are_exact() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE composite_ranges (
            id INT PRIMARY KEY,
            tenant VARCHAR(8) COLLATE utf8mb4_bin NOT NULL,
            score INT,
            active INT NOT NULL,
            INDEX ix_tenant_score_active (tenant, score, active)
        )",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO composite_ranges VALUES
         (1,'a',10,1),(2,'a',11,1),(3,'a',12,0),(4,'a',13,1),
         (5,'A',11,1),(6,'b',11,1),(7,'a',NULL,1)",
    )
    .await
    .unwrap();

    // Both endpoint modes, repeated bounds (the strongest wins), binary
    // collation on the equality prefix, and a residual predicate.
    let ids: Vec<i64> = c
        .query(
            "SELECT id FROM composite_ranges
             WHERE tenant = 'a' AND score >= 10 AND score > 10
               AND score <= 13 AND score < 13 AND active = 1
             ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(ids, vec![2]);
    let ids: Vec<i64> = c
        .query(
            "SELECT id FROM composite_ranges
             WHERE tenant = 'A' AND score BETWEEN 11 AND 11 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(ids, vec![5]);

    // COUNT(*) can stay entirely in the composite-index keyspace when every
    // conjunct is covered. A residual or duplicate equality must retain the
    // ordinary fetch-and-recheck path.
    let count: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM composite_ranges
             WHERE tenant = 'a' AND score BETWEEN 10 AND 13",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 4);
    let residual_count: i64 = c
        .query_first(
            "SELECT COUNT(*) FROM composite_ranges
             WHERE tenant = 'a' AND score BETWEEN 10 AND 13 AND active = 1",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(residual_count, 3);

    // Index maintenance and reads share the transaction snapshot.
    c.query_drop("BEGIN").await.unwrap();
    c.query_drop("INSERT INTO composite_ranges VALUES (8,'a',12,1)")
        .await
        .unwrap();
    let ids: Vec<i64> = c
        .query(
            "SELECT id FROM composite_ranges
             WHERE tenant = 'a' AND score >= 12 AND score <= 12 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(ids, vec![3, 8]);
    c.query_drop("UPDATE composite_ranges SET score = 20 WHERE id = 2")
        .await
        .unwrap();
    c.query_drop("DELETE FROM composite_ranges WHERE id = 3")
        .await
        .unwrap();
    let ids: Vec<i64> = c
        .query(
            "SELECT id FROM composite_ranges
             WHERE tenant = 'a' AND score BETWEEN 10 AND 13 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(ids, vec![1, 4, 8]);
    c.query_drop("ROLLBACK").await.unwrap();

    // Contradictory/repeated prefix and range predicates must never widen the
    // lookup selected from the first usable composite index.
    let ids: Vec<i64> = c
        .query(
            "SELECT id FROM composite_ranges
             WHERE tenant = 'a' AND tenant = 'b'
               AND score >= 10 AND score < 10 ORDER BY id",
        )
        .await
        .unwrap();
    assert!(ids.is_empty());

    c.query_drop(
        "CREATE TABLE composite_ci (
            id INT PRIMARY KEY,
            tenant VARCHAR(8) COLLATE utf8mb4_0900_ai_ci NOT NULL,
            score INT NOT NULL,
            INDEX ix_ci (tenant, score)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO composite_ci VALUES (1,'Cafe',10),(2,'CAFÉ',11),(3,'other',10)")
        .await
        .unwrap();
    let ids: Vec<i64> = c
        .query(
            "SELECT id FROM composite_ci
             WHERE tenant = 'café' AND score BETWEEN 10 AND 11 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(ids, vec![1, 2]);

    // A nullable trailing indexed column makes the composite range unsafe;
    // falling back must retain rows whose index entry was intentionally omitted.
    c.query_drop(
        "CREATE TABLE nullable_tail (
            id INT PRIMARY KEY, a INT NOT NULL, b INT NOT NULL, tail INT,
            INDEX ix_ab_tail (a, b, tail)
        )",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO nullable_tail VALUES (1,7,10,NULL),(2,7,11,1)")
        .await
        .unwrap();
    let ids: Vec<i64> = c
        .query("SELECT id FROM nullable_tail WHERE a = 7 AND b >= 10 ORDER BY id")
        .await
        .unwrap();
    assert_eq!(ids, vec![1, 2]);
}

// `col IN (literals)` on an indexed column is served by index lookups rather than a
// scan that tests membership per row. The planner may still choose a scan for a wide
// list, so this pins the *results* across every shape that path has to get right --
// duplicates, NULL in the list, negative literals, NOT IN, a residual conjunct, the
// primary key, strings, and LIMIT over the deduplicated set.
#[tokio::test]
async fn in_list_lookups_return_correct_rows() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE il (id INT PRIMARY KEY, g INT, s VARCHAR(16))")
        .await
        .unwrap();
    for lo in (1..=8_000).step_by(1000) {
        let vals: Vec<String> = (lo..lo + 1000)
            .map(|i| format!("({i},{},'v{}')", i % 40, i % 40))
            .collect();
        c.query_drop(format!("INSERT INTO il VALUES {}", vals.join(",")))
            .await
            .unwrap();
    }
    c.query_drop("CREATE INDEX ix_g ON il (g)").await.unwrap();
    c.query_drop("CREATE INDEX ix_s ON il (s)").await.unwrap();

    let per_group = 8_000 / 40; // 200
    for (sql, want) in [
        ("SELECT COUNT(*) FROM il WHERE g IN (1,2,3,4,5)", 5 * per_group),
        // Duplicates must not double-count, and a NULL element matches nothing.
        ("SELECT COUNT(*) FROM il WHERE g IN (1,1,2,2,NULL,3)", 3 * per_group),
        ("SELECT COUNT(*) FROM il WHERE g IN (-1,-2)", 0),
        ("SELECT COUNT(*) FROM il WHERE g IN (7)", per_group),
        // NOT IN is the complement and must not use the lookup path.
        (
            "SELECT COUNT(*) FROM il WHERE g NOT IN (1,2,3,4,5)",
            8_000 - 5 * per_group,
        ),
        // A residual conjunct is re-applied to the fetched rows.
        (
            "SELECT COUNT(*) FROM il WHERE g IN (1,2) AND id > 4000",
            (1..=8_000i64).filter(|&i| (i % 40 == 1 || i % 40 == 2) && i > 4000).count() as i64,
        ),
        ("SELECT COUNT(*) FROM il WHERE id IN (1,2,3,4,5)", 5),
        ("SELECT COUNT(*) FROM il WHERE id IN (1,1,2)", 2),
        ("SELECT COUNT(*) FROM il WHERE s IN ('v1','v2')", 2 * per_group),
        // A list covering the whole table falls back to a scan; still exact.
        (
            "SELECT COUNT(*) FROM il WHERE g IN (0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39)",
            8_000,
        ),
        // OR of two INs must not be mistaken for one index-usable list.
        ("SELECT COUNT(*) FROM il WHERE g IN (1) OR g IN (2)", 2 * per_group),
    ] {
        let got: Option<i64> = c.query_first(sql).await.unwrap();
        assert_eq!(got, Some(want), "{sql}");
    }

    // Literals of a different type than the column must be coerced before they are
    // encoded as index keys. Clients can bind integers as quoted strings; without
    // coercion the lookup found nothing while an equivalent scan found the rows.
    for (sql, want) in [
        ("SELECT COUNT(*) FROM il WHERE id IN ('1','2')", 2i64),
        ("SELECT COUNT(*) FROM il WHERE id IN ('1',2)", 2),
        ("SELECT COUNT(*) FROM il WHERE id IN (1.0,2.0)", 2),
        (
            "SELECT COUNT(*) FROM il WHERE g IN ('1','2')",
            2 * per_group,
        ),
        // Not representable in the column type: matches nothing, as in MySQL.
        ("SELECT COUNT(*) FROM il WHERE id IN ('abc')", 0),
    ] {
        let got: Option<i64> = c.query_first(sql).await.unwrap();
        assert_eq!(got, Some(want), "{sql}");
    }

    // Aggregates and ordered output over the lookup path.
    let got: Option<i64> = c
        .query_first("SELECT SUM(id) FROM il WHERE g IN (7,8,9)")
        .await
        .unwrap();
    let want: i64 = (1..=8_000i64)
        .filter(|&i| (7..=9).contains(&(i % 40)))
        .sum();
    assert_eq!(got, Some(want));
    let rows: Vec<i64> = c
        .query("SELECT id FROM il WHERE g IN (1,2) ORDER BY id LIMIT 5")
        .await
        .unwrap();
    assert_eq!(rows, vec![1, 2, 41, 42, 81]);
}

// Window functions: the projection is classified once rather than rebuilt per row,
// and partition keys are raw bytes with a fast path for the unpartitioned case. Those
// are pure optimisations, so this test pins the *results* for every shape the
// classification distinguishes: the item being a window call, containing one inside a
// larger expression, and containing none.
//
// Every ORDER BY here includes a tiebreaker on purpose. Ordering by a column with
// duplicates leaves ROW_NUMBER implementation-defined for the tied rows, which makes
// such a query useless as an oracle -- a lesson learned when an unstable query looked
// like a regression.
#[tokio::test]
async fn window_functions_are_exact() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE w (id INT PRIMARY KEY, g INT, amt INT)")
        .await
        .unwrap();
    // amt deliberately has ties within each g, so the tiebreaker matters.
    for i in 1..=60 {
        c.query_drop(format!("INSERT INTO w VALUES ({i}, {}, {})", i % 3, i % 10))
            .await
            .unwrap();
    }

    // Unpartitioned: the fast path that skips partition hashing entirely.
    let rows: Vec<(i64, i64)> = c
        .query("SELECT id, ROW_NUMBER() OVER (ORDER BY amt, id) FROM w ORDER BY id LIMIT 5")
        .await
        .unwrap();
    assert_eq!(rows.len(), 5);
    // id 10,20,30,... have amt 0, so id=10 is row 1 overall.
    assert_eq!(rows[0].0, 1);

    // Row numbers must be a permutation of 1..n with no gaps or repeats.
    let nums: Vec<i64> = c
        .query("SELECT ROW_NUMBER() OVER (ORDER BY amt, id) FROM w")
        .await
        .unwrap();
    let mut sorted = nums.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, (1..=60).collect::<Vec<i64>>());

    // Partitioned: each partition restarts at 1 and covers its own rows.
    let rows: Vec<(i64, i64)> = c
        .query("SELECT g, MAX(r) FROM (SELECT g, ROW_NUMBER() OVER (PARTITION BY g ORDER BY amt, id) r FROM w) x GROUP BY g ORDER BY g")
        .await
        .unwrap();
    assert_eq!(rows, vec![(0, 20), (1, 20), (2, 20)]);

    // An aggregate window over a partition.
    let rows: Vec<(i64, i64)> = c
        .query("SELECT g, SUM(s) FROM (SELECT DISTINCT g, SUM(amt) OVER (PARTITION BY g) s FROM w) x GROUP BY g ORDER BY g")
        .await
        .unwrap();
    assert_eq!(rows.len(), 3);

    // A window call nested inside a larger expression (the substitution path).
    let rows: Vec<(i64, i64)> = c
        .query("SELECT id, ROW_NUMBER() OVER (ORDER BY amt, id) + 100 FROM w ORDER BY id LIMIT 3")
        .await
        .unwrap();
    assert!(rows.iter().all(|&(_, v)| v > 100));

    // A projection item with no window function alongside one that has.
    let rows: Vec<(i64, i64, i64)> = c
        .query("SELECT id, id * 2, ROW_NUMBER() OVER (ORDER BY id) FROM w ORDER BY id LIMIT 4")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 2, 1), (2, 4, 2), (3, 6, 3), (4, 8, 4)]);

    // Wildcards expand alongside a window expression, including when the
    // window query is wrapped to filter on its generated row number.
    let rows: Vec<(i64, i64, i64, i64)> = c
        .query(
            "SELECT * FROM (
                 SELECT *, ROW_NUMBER() OVER (PARTITION BY g ORDER BY id DESC) AS row_num
                 FROM w WHERE id <= 6
             ) AS limited
             WHERE row_num <= 1 ORDER BY g",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(6, 0, 6, 1), (4, 1, 4, 1), (5, 2, 5, 1)]);

    // RANK/DENSE_RANK over ties: tie-insensitive, so exact regardless of order.
    let rows: Vec<(i64, i64, i64)> = c
        .query("SELECT amt, RANK() OVER (ORDER BY amt), DENSE_RANK() OVER (ORDER BY amt) FROM w ORDER BY amt, id LIMIT 7")
        .await
        .unwrap();
    assert!(rows.iter().all(|&(_, r, d)| r >= d));
    assert_eq!(rows[0].1, 1);
    assert_eq!(rows[0].2, 1);
}

#[tokio::test]
async fn numeric_range_and_groups_window_frames_are_exact() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE wf (id INT PRIMARY KEY, g INT, k INT, v INT)")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO wf VALUES
         (1, 1, 1, 10), (2, 1, 2, 20), (3, 1, 2, 30),
         (4, 1, 4, 40), (5, 1, 7, 50), (6, 2, 2, 60),
         (7, 2, 5, 70), (8, 2, NULL, 80), (9, 2, NULL, 90)",
    )
    .await
    .unwrap();

    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT id, SUM(v) OVER (
                 PARTITION BY g ORDER BY k
                 RANGE BETWEEN 2 PRECEDING AND CURRENT ROW
             ) FROM wf WHERE g = 1 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 10), (2, 60), (3, 60), (4, 90), (5, 50)]);

    let window_plan: mysql_async::Row = c
        .query_first(
            "EXPLAIN SELECT SUM(v) OVER (ORDER BY k RANGE BETWEEN 2 PRECEDING \
             AND CURRENT ROW) FROM wf",
        )
        .await
        .unwrap()
        .unwrap();
    assert!(window_plan
        .get::<String, _>("Extra")
        .is_some_and(|extra| extra.contains("Incremental window aggregate")));
    let distinct_plan: mysql_async::Row = c
        .query_first("EXPLAIN SELECT DISTINCT g FROM wf")
        .await
        .unwrap()
        .unwrap();
    assert!(distinct_plan
        .get::<String, _>("Extra")
        .is_some_and(|extra| extra.contains("Distinct (spill-capable)")));

    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT id, SUM(v) OVER (
                 ORDER BY k DESC RANGE BETWEEN 2 PRECEDING AND 1 FOLLOWING
             ) FROM wf WHERE g = 1 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 60), (2, 100), (3, 100), (4, 40), (5, 50)]);

    // GROUPS counts peer groups rather than physical rows and accepts a
    // multi-column ordering key.
    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT id, COUNT(*) OVER (
                 ORDER BY k, g
                 GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING
             ) FROM wf WHERE g = 1 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 3), (2, 4), (3, 4), (4, 4), (5, 2)]);

    // A numeric RANGE offset on a NULL ordering value is its NULL peer group.
    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT id, COUNT(*) OVER (
                 ORDER BY k RANGE BETWEEN 3 PRECEDING AND 3 FOLLOWING
             ) FROM wf WHERE g = 2 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(6, 2), (7, 2), (8, 2), (9, 2)]);

    c.query_drop("CREATE TABLE wf_exact (id INT PRIMARY KEY, k BIGINT)")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO wf_exact VALUES
         (1, 9007199254740992), (2, 9007199254740993)",
    )
    .await
    .unwrap();
    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT id, COUNT(*) OVER (
                 ORDER BY k RANGE BETWEEN 0 PRECEDING AND 0 FOLLOWING
             ) FROM wf_exact ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 1), (2, 1)]);

    // A valid frame can lie wholly before the partition. Its upper-bound
    // search must produce an empty frame rather than an out-of-range slice.
    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT id, COUNT(*) OVER (
                 ORDER BY k RANGE BETWEEN 20 PRECEDING AND 10 PRECEDING
             ) FROM wf WHERE g = 1 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 0), (2, 0), (3, 0), (4, 0), (5, 0)]);

    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT id, COUNT(*) OVER (
                 ORDER BY k GROUPS BETWEEN 4 PRECEDING AND 3 PRECEDING
             ) FROM wf WHERE g = 1 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 0), (2, 0), (3, 0), (4, 0), (5, 1)]);

    // DESC ordering and NULL peers exercise the opposite boundary direction.
    let rows: Vec<(i64, i64)> = c
        .query(
            "SELECT id, COUNT(*) OVER (
                 ORDER BY k DESC RANGE BETWEEN 1 PRECEDING AND CURRENT ROW
             ) FROM wf WHERE g = 2 ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(6, 1), (7, 1), (8, 2), (9, 2)]);

    let err = c
        .query_iter(
            "SELECT SUM(v) OVER (
                 ORDER BY k, id RANGE BETWEEN 1 PRECEDING AND CURRENT ROW
             ) FROM wf",
        )
        .await
        .unwrap_err();
    assert!(err
        .to_string()
        .contains("requires exactly one ORDER BY expression"));

    let err = c
        .query_iter(
            "SELECT SUM(v) OVER (
                 ORDER BY k RANGE BETWEEN k PRECEDING AND CURRENT ROW
             ) FROM wf",
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, mysql_async::Error::Server(e) if e.code == 1064),
        "{err}"
    );

    let err = c
        .query_iter(
            "SELECT SUM(v) OVER (
                 ORDER BY k GROUPS BETWEEN 1.5 PRECEDING AND CURRENT ROW
             ) FROM wf",
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("of non-integral type"));
}

/// A window's columns have MySQL's types over a derived table as over a
/// table, by both protocols (MySQL 8.4.3's types and flags).
#[tokio::test]
async fn window_columns_have_mysqls_types_over_any_from() {
    use MySqlColumnType::*;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE wt (id INT PRIMARY KEY, s VARCHAR(5), d DECIMAL(10,2), dt DATE)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO wt VALUES (1, 'a', 1.50, '2024-01-01'), (2, 'b', NULL, NULL)")
        .await
        .unwrap();
    // Type, NOT NULL, UNSIGNED.
    let want = [
        (MYSQL_TYPE_LONGLONG, true, true),
        (MYSQL_TYPE_DOUBLE, true, false),
        (MYSQL_TYPE_LONGLONG, true, false),
        (MYSQL_TYPE_NEWDECIMAL, false, false),
        (MYSQL_TYPE_VAR_STRING, false, false),
        (MYSQL_TYPE_DATE, false, false),
        (MYSQL_TYPE_LONGLONG, false, false),
        (MYSQL_TYPE_DOUBLE, false, false),
    ];
    for from in [
        "wt",
        "(SELECT * FROM wt) q",
        "wt JOIN (SELECT 1) one",
        "(SELECT * FROM wt UNION ALL SELECT * FROM wt WHERE id > 9) q",
    ] {
        let sql = format!(
            "SELECT ROW_NUMBER() OVER w, PERCENT_RANK() OVER w, COUNT(*) OVER w, SUM(id) OVER w, \
             LAG(s) OVER w, FIRST_VALUE(dt) OVER w, MAX(id) OVER w, STDDEV(d) OVER w \
             FROM {from} WHERE id < ? WINDOW w AS (ORDER BY id)"
        );
        let mut text = c.query_iter(sql.replace('?', "5")).await.unwrap();
        let text_columns = text.columns_ref().to_vec();
        let text_rows: Vec<mysql_async::Row> = text.collect().await.unwrap();
        drop(text);
        let mut binary = c.exec_iter(sql.as_str(), (5,)).await.unwrap();
        let binary_columns = binary.columns_ref().to_vec();
        let binary_rows: Vec<mysql_async::Row> = binary.collect().await.unwrap();
        drop(binary);
        for columns in [&text_columns, &binary_columns] {
            let got: Vec<_> = columns
                .iter()
                .map(|column| {
                    let flags = column.flags();
                    (
                        column.column_type(),
                        flags.contains(MySqlColumnFlags::NOT_NULL_FLAG),
                        flags.contains(MySqlColumnFlags::UNSIGNED_FLAG),
                    )
                })
                .collect();
            assert_eq!(got, want, "{from}");
        }
        assert_eq!((text_rows.len(), binary_rows.len()), (2, 2), "{from}");
        for rows in [text_rows, binary_rows] {
            let [first, second] = <[_; 2]>::try_from(rows).unwrap();
            assert_eq!(first.get::<Option<String>, _>(4).unwrap(), None, "{from}");
            assert_eq!(second.get::<u64, _>(0).unwrap(), 2, "{from}");
            assert_eq!(second.get::<f64, _>(1).unwrap(), 1.0, "{from}");
            assert_eq!(second.get::<i64, _>(3).unwrap(), 3, "{from}");
            assert_eq!(second.get::<String, _>(4).unwrap(), "a", "{from}");
            assert_eq!(second.get::<i64, _>(6).unwrap(), 2, "{from}");
        }
    }
}

// Statements containing non-ASCII text must not panic the connection. The keyword
// sniffers sliced the SQL by byte offset, so a multi-byte character straddling that
// offset (`SELECT 'æ'='ae'` -- 'æ' spans bytes 8..10, "drop user" is 9 bytes) aborted
// the worker. Newly reachable once the default collation made such literals ordinary.
#[tokio::test]
async fn non_ascii_literals_do_not_panic_the_connection() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "SELECT 'æ'='ae'",
        "SELECT 'café'='cafe'",
        "SELECT 'Straße'='Strasse'",
        "SELECT 'ø'='o'",
        "SELECT 'Ærlig' < 'cat'",
    ] {
        let got: Option<i64> = c.query_first(sql).await.unwrap_or_else(|e| {
            panic!("{sql} should evaluate, got: {e}");
        });
        assert_eq!(
            got,
            Some(1),
            "{sql} should be true under utf8mb4_0900_ai_ci"
        );
    }
    // The session survives and still works.
    let got: Option<i64> = c.query_first("SELECT 1").await.unwrap();
    assert_eq!(got, Some(1));
}

// Once the default collation is accent-insensitive, two keys that fold together are a
// genuine duplicate. The collation migration reports exactly this as a collision when
// it finds the pair in existing data rather than dropping one of the rows; here the
// same rule is checked at insert time, which is the path every new database takes.
#[tokio::test]
async fn keys_that_fold_together_collide_instead_of_silently_replacing() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE cm (name VARCHAR(60) PRIMARY KEY, n INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO cm VALUES ('aeble', 1)")
        .await
        .unwrap();
    let err = c.query_drop("INSERT INTO cm VALUES ('\u{e6}ble', 2)").await;
    assert!(
        err.is_err(),
        "'\u{e6}ble' folds to 'aeble' and must be refused as a duplicate key"
    );
    // The original row is untouched -- the second insert must not have replaced it.
    let got: Option<i64> = c
        .query_first("SELECT n FROM cm WHERE name = 'aeble'")
        .await
        .unwrap();
    assert_eq!(got, Some(1));
    let got: Option<i64> = c.query_first("SELECT COUNT(*) FROM cm").await.unwrap();
    assert_eq!(got, Some(1));
    // Both spellings find the surviving row.
    let got: Option<i64> = c
        .query_first("SELECT n FROM cm WHERE name = '\u{e6}ble'")
        .await
        .unwrap();
    assert_eq!(got, Some(1));
}

/// Result columns advertise the declared width and the right collation.
///
/// MySQL reports character columns in *bytes* under the column's charset, so a
/// `VARCHAR(32)` in utf8mb4 is 128, and clients divide by the charset's
/// maximum byte length to recover 32. Advertising the unbounded text capacity
/// with a utf8mb3 collation -- which is what this server did before -- makes
/// every client compute a nonsense width: PyMySQL reported 21845 for
/// `VARCHAR(32)` where MySQL 8.4 reports 128.
///
/// Every expected value here was read off MySQL 8.4 rather than derived.
#[tokio::test]
async fn result_columns_advertise_declared_widths_and_collations() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(
        "CREATE TABLE widths (
            a VARCHAR(32),
            b CHAR(8),
            c TEXT,
            d VARBINARY(16),
            e BINARY(4),
            f BLOB,
            g JSON,
            h BIGINT UNSIGNED,
            i DECIMAL(10,2)
        )",
    )
    .await
    .unwrap();

    let result = c.query_iter("SELECT * FROM widths").await.unwrap();
    let columns = result.columns_ref().to_vec();

    assert_eq!(
        columns
            .iter()
            .map(|column| column.column_length())
            .collect::<Vec<_>>(),
        [
            32 * 4,     // VARCHAR(32) utf8mb4
            8 * 4,      // CHAR(8) utf8mb4
            65_535 * 4, // TEXT utf8mb4
            16,         // VARBINARY(16) is bytes already
            4,          // BINARY(4)
            65_535,     // BLOB
            u32::MAX,   // JSON
            20,         // BIGINT UNSIGNED
            10 + 1 + 1, // DECIMAL(10,2): digits, point, sign
        ]
    );

    // utf8mb4_0900_ai_ci on character columns, binary on everything else --
    // clients key their length arithmetic off this.
    const UTF8MB4: u16 = 255;
    const BINARY: u16 = 63;
    assert_eq!(
        columns
            .iter()
            .map(|column| column.character_set())
            .collect::<Vec<_>>(),
        [UTF8MB4, UTF8MB4, UTF8MB4, BINARY, BINARY, BINARY, BINARY, BINARY, BINARY]
    );
}

/// A table written before declared types were stored has no width sidecar, and
/// must keep working: the width falls back to the unbounded capacity rather
/// than reporting zero or failing.
#[tokio::test]
async fn columns_without_a_declared_width_fall_back_to_unbounded() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // `TEXT` and `BLOB` genuinely have no declared width, which is the same
    // shape the loader sees for a pre-sidecar catalog.
    c.query_drop("CREATE TABLE unbounded (t TEXT, b BLOB)")
        .await
        .unwrap();

    let result = c.query_iter("SELECT * FROM unbounded").await.unwrap();
    let columns = result.columns_ref().to_vec();
    assert_eq!(columns[0].column_length(), 65_535 * 4);
    assert_eq!(columns[1].column_length(), 65_535);
}

#[tokio::test]
async fn simple_correlated_exists_and_not_exists_preserve_sql_semantics() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE corr_outer (id INT, enabled INT)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE corr_inner (outer_id INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO corr_outer VALUES (1, 1), (2, 1), (3, 0), (NULL, 1)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO corr_inner VALUES (1), (3), (NULL), (1)")
        .await
        .unwrap();

    let exists: Vec<Option<i64>> = c
        .query(
            "SELECT o.id FROM corr_outer o
             WHERE o.enabled = 1
               AND EXISTS (SELECT 1 FROM corr_inner i WHERE i.outer_id = o.id)
             ORDER BY o.id",
        )
        .await
        .unwrap();
    assert_eq!(exists, [Some(1)]);

    let plan: mysql_async::Row = c
        .query_first(
            "EXPLAIN SELECT o.id FROM corr_outer o WHERE o.enabled = 1 \
             AND EXISTS (SELECT 1 FROM corr_inner i WHERE i.outer_id = o.id)",
        )
        .await
        .unwrap()
        .unwrap();
    assert!(plan
        .get::<String, _>("Extra")
        .is_some_and(|extra| extra.contains("Using semi-join membership")));

    let not_exists: Vec<Option<i64>> = c
        .query(
            "SELECT o.id FROM corr_outer o
             WHERE o.enabled = 1
               AND NOT EXISTS (SELECT 1 FROM corr_inner i WHERE o.id = i.outer_id)
             ORDER BY o.id",
        )
        .await
        .unwrap();
    assert_eq!(not_exists, [None, Some(2)]);

    // Aggregate EXISTS has different semantics: COUNT returns one row even
    // when the correlated WHERE matches nothing, so it must stay on the
    // general correlated-subquery path rather than membership execution.
    let aggregate_exists: Vec<Option<i64>> = c
        .query(
            "SELECT o.id FROM corr_outer o
             WHERE o.enabled = 1
               AND EXISTS (SELECT COUNT(*) FROM corr_inner i WHERE i.outer_id = o.id)
             ORDER BY o.id",
        )
        .await
        .unwrap();
    assert_eq!(aggregate_exists, [None, Some(1), Some(2)]);

    // An additional uncorrelated subquery in the residual predicate also
    // deliberately falls back; direct membership only handles outer-local
    // residual conjuncts.
    let residual_subquery: Vec<Option<i64>> = c
        .query(
            "SELECT o.id FROM corr_outer o
             WHERE EXISTS (SELECT 1)
               AND EXISTS (SELECT 1 FROM corr_inner i WHERE i.outer_id = o.id)
             ORDER BY o.id",
        )
        .await
        .unwrap();
    assert_eq!(residual_subquery, [Some(1), Some(3)]);
}

#[tokio::test]
async fn insert_trigger_cache_is_invalidated_by_trigger_ddl() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE trigger_source (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE trigger_audit (id INT PRIMARY KEY)")
        .await
        .unwrap();

    // The first insert caches the absence of triggers.
    c.query_drop("INSERT INTO trigger_source VALUES (1)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TRIGGER source_audit AFTER INSERT ON trigger_source \
         FOR EACH ROW INSERT INTO trigger_audit VALUES (NEW.id)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO trigger_source VALUES (2)")
        .await
        .unwrap();

    let audit: Vec<i64> = c
        .query("SELECT id FROM trigger_audit ORDER BY id")
        .await
        .unwrap();
    assert_eq!(audit, [2]);
}

/// The binary protocol sends BLOBs and strings alike as bytes. Rendering a bound
/// parameter through a `String` replaced every non-UTF-8 byte with U+FFFD and
/// raised no error: seven bytes in, fifteen back. Every driver that uses
/// server-side prepared statements for binary data was affected.
#[tokio::test]
async fn binary_blob_survives_a_prepared_statement_byte_for_byte() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE blobs (id INT PRIMARY KEY, b BLOB, note TEXT)")
        .await
        .unwrap();

    // A NUL, a lone continuation byte, 0xFF/0xFE, a quote, a backslash, and a
    // truncated multi-byte lead byte: none of it is valid UTF-8 as a whole.
    let payload: Vec<u8> = vec![0x00, 0x80, 0xFF, 0xFE, 0x27, 0x5C, 0xC3];
    c.exec_drop(
        "INSERT INTO blobs VALUES (?, ?, ?)",
        (1i32, payload.clone(), "it's \\ text"),
    )
    .await
    .unwrap();

    let back: Option<(Vec<u8>, String)> = c
        .query_first("SELECT b, note FROM blobs WHERE id = 1")
        .await
        .unwrap();
    let (blob, note) = back.expect("row");
    assert_eq!(blob, payload, "binary parameter must round-trip exactly");
    // And a text parameter alongside it still takes the quoted path, with its
    // escaping intact.
    assert_eq!(note, "it's \\ text");

    // The same bytes bound in a WHERE clause must match the stored row.
    let hit: Option<i32> = c
        .exec_first("SELECT id FROM blobs WHERE b = ?", (payload,))
        .await
        .unwrap();
    assert_eq!(
        hit,
        Some(1),
        "a binary parameter must compare equal to itself"
    );
}

/// A procedure body that cannot be parsed must be refused when it is created,
/// by the person who wrote it -- not stored, and not first discovered by
/// whoever calls it. Before this, the body was parsed only at CALL, where a
/// cursor declared without a name hit an `unwrap()` and, under the release
/// profile's `panic = "abort"`, took the whole server down.
#[tokio::test]
async fn a_malformed_procedure_body_is_refused_at_create_and_the_server_survives() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let err = c
        .query_drop("CREATE PROCEDURE p_bad() BEGIN DECLARE  cursor FOR SELECT 1; END")
        .await
        .expect_err("a nameless cursor must be rejected");
    // MySQL's syntax error, near what it stops at.
    let mysql_async::Error::Server(err) = err else {
        panic!("{err}");
    };
    assert_eq!(err.code, 1064);
    assert!(
        err.message.contains("near 'cursor FOR SELECT 1; END'"),
        "unexpected error: {}",
        err.message
    );

    // Nothing was stored, and the connection -- and the server -- are fine.
    let missing = c.query_drop("CALL p_bad()").await.expect_err("not created");
    assert!(missing.to_string().contains("does not exist"), "{missing}");
    let one: i64 = c.query_first("SELECT 1").await.unwrap().unwrap();
    assert_eq!(one, 1);

    // A well-formed cursor still works end to end: every fetched row lands in
    // a table the caller can count afterwards.
    c.query_drop("CREATE TABLE nums (n INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("CREATE TABLE seen (n INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO nums VALUES (1), (2), (3)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE PROCEDURE p_ok() BEGIN \
           DECLARE done INT DEFAULT 0; \
           DECLARE v INT; \
           DECLARE cur CURSOR FOR SELECT n FROM nums ORDER BY n; \
           DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = 1; \
           OPEN cur; \
           read_loop: LOOP \
             FETCH cur INTO v; \
             IF done = 1 THEN LEAVE read_loop; END IF; \
             INSERT INTO seen VALUES (v); \
           END LOOP; \
           CLOSE cur; \
         END",
    )
    .await
    .unwrap();
    c.query_drop("CALL p_ok()").await.unwrap();
    let seen: i64 = c
        .query_first("SELECT COUNT(*) FROM seen")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen, 3, "the cursor should have visited every row");
}

/// sqlx-mysql runs this on every new connection before the application's first
/// statement. Refusing either half meant no sqlx application could connect at
/// all -- the failure arrived before the first real query, with nothing the
/// application had written anywhere in sight.
#[tokio::test]
async fn sqlx_connection_setup_is_accepted_over_the_wire() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    // Verbatim from sqlx-mysql 0.9.0, src/options/connect.rs.
    c.query_drop(
        "SET sql_mode=(SELECT CONCAT(@@sql_mode, ',PIPES_AS_CONCAT,NO_ENGINE_SUBSTITUTION')),\
         time_zone='+00:00'",
    )
    .await
    .expect("sqlx's first statement");
    c.query_drop("SET NAMES utf8mb4 COLLATE utf8mb4_unicode_ci")
        .await
        .expect("sqlx's second statement");

    let (mode, tz, global_tz): (String, String, String) = c
        .query_first("SELECT @@sql_mode, @@session.time_zone, @@global.time_zone")
        .await
        .unwrap()
        .unwrap();
    assert!(mode.contains("PIPES_AS_CONCAT"), "{mode}");
    assert!(
        mode.contains("STRICT_TRANS_TABLES"),
        "prior mode kept: {mode}"
    );
    assert_eq!(tz, "+00:00");
    assert_eq!(global_tz, "SYSTEM");

    // And the connection is usable for ordinary work afterwards.
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, v TEXT)")
        .await
        .unwrap();
    c.exec_drop("INSERT INTO t VALUES (?, ?)", (1i32, "ok"))
        .await
        .unwrap();
    let v: Option<String> = c
        .exec_first("SELECT v FROM t WHERE id = ?", (1i32,))
        .await
        .unwrap();
    assert_eq!(v.as_deref(), Some("ok"));

    // A second connection starts clean: the setting was session-scoped.
    let mut other = srv.conn().await;
    let tz2: Option<String> = other.query_first("SELECT @@time_zone").await.unwrap();
    assert_eq!(tz2.as_deref(), Some("SYSTEM"));
}

/// NOW() and its family are frozen to one instant per statement (MySQL). Before,
/// each call read the clock fresh, so `NOW() = NOW()` was false and an INSERT
/// with two NOW() columns stored two different timestamps -- which an ORM that
/// sets created_at and updated_at together does not expect.
#[tokio::test]
async fn now_is_frozen_within_a_statement() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let same: i64 = c
        .query_first("SELECT NOW() = NOW()")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(same, 1, "two NOW() reads in one statement must agree");
    let same2: i64 = c
        .query_first("SELECT NOW() = CURRENT_TIMESTAMP()")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(same2, 1);

    // Across rows of one INSERT, every NOW() is the same instant.
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, a DATETIME, b DATETIME)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t VALUES (1, NOW(), NOW()), (2, NOW(), NOW())")
        .await
        .unwrap();
    let per_row: Vec<i64> = c.query("SELECT a = b FROM t ORDER BY id").await.unwrap();
    assert_eq!(per_row, vec![1, 1], "a and b agree in every row");
    let cross: i64 = c
        .query_first("SELECT (SELECT a FROM t WHERE id=1) = (SELECT a FROM t WHERE id=2)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cross, 1, "all NOW() in one INSERT are the same instant");
}

/// A BEFORE trigger's `SET NEW.a = x, NEW.b = y` applies every assignment, in
/// order, each seeing the ones before it. Only the first used to be applied,
/// the rest dropped without an error; and a `;` inside a string literal in the
/// body broke every statement that fired the trigger. Both as in MySQL 8.4.
#[tokio::test]
async fn before_trigger_applies_every_assignment_of_a_set() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE trig_set (id INT PRIMARY KEY, a INT, b INT, s VARCHAR(20))",
        "CREATE TRIGGER trig_set_ins BEFORE INSERT ON trig_set FOR EACH ROW
         SET NEW.a = 1, NEW.b = NEW.a + 1",
        "CREATE TRIGGER trig_set_upd BEFORE UPDATE ON trig_set FOR EACH ROW
         BEGIN SET NEW.s = CONCAT('x;y', ','), NEW.b := 9; SET NEW.a = NEW.a * 10; END",
        "INSERT INTO trig_set (id) VALUES (1)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let inserted: (i64, i64) = c
        .query_first("SELECT a, b FROM trig_set")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(inserted, (1, 2));

    c.query_drop("UPDATE trig_set SET a = 5 WHERE id = 1")
        .await
        .unwrap();
    let updated: (i64, i64, String) = c
        .query_first("SELECT a, b, s FROM trig_set")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated, (50, 9, "x;y,".to_string()));
}

/// `IF [NOT] EXISTS` on user and role DDL is honoured, the errors without it
/// are MySQL's 1396, and a statement naming several accounts is all or nothing.
/// `DROP USER IF EXISTS` and `CREATE USER IF NOT EXISTS` used to fail like the
/// plain forms; `CREATE ROLE` overwrote an existing user, password and all, and
/// `DROP ROLE` of a missing name succeeded. Each case as MySQL 8.4 answers it.
#[tokio::test]
async fn account_ddl_honours_if_exists_and_is_all_or_nothing() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    let code = |e: mysql_async::Error| match e {
        mysql_async::Error::Server(e) => (e.code, e.message),
        other => panic!("expected a server error, got {other:?}"),
    };

    c.query_drop("CREATE USER carol IDENTIFIED BY 'Passw0rd!x'")
        .await
        .unwrap();
    let dup = c
        .query_drop("CREATE USER carol IDENTIFIED BY 'Passw0rd!x'")
        .await
        .unwrap_err();
    assert_eq!(
        code(dup),
        (1396, "Operation CREATE USER failed for 'carol'@'%'".into())
    );
    // Left as it is, password included.
    c.query_drop("CREATE USER IF NOT EXISTS carol IDENTIFIED BY 'Other0rd!x'")
        .await
        .unwrap();
    srv.conn_as("carol", "Passw0rd!x").await; // she keeps her password

    c.query_drop("DROP USER IF EXISTS nobody").await.unwrap();
    let missing = c.query_drop("DROP USER nobody").await.unwrap_err();
    assert_eq!(
        code(missing),
        (1396, "Operation DROP USER failed for 'nobody'@'%'".into())
    );
    // One missing name drops none of them.
    c.query_drop("DROP USER carol, nobody").await.unwrap_err();
    c.query_drop("DROP USER IF EXISTS carol, nobody")
        .await
        .unwrap();

    // CREATE ROLE never overwrites an account, user or role.
    c.query_drop("CREATE USER dave IDENTIFIED BY 'Passw0rd!x'")
        .await
        .unwrap();
    let over = c.query_drop("CREATE ROLE dave").await.unwrap_err();
    assert_eq!(
        code(over),
        (1396, "Operation CREATE ROLE failed for 'dave'@'%'".into())
    );
    srv.conn_as("dave", "Passw0rd!x").await; // still a user
    c.query_drop("CREATE ROLE r1").await.unwrap();
    c.query_drop("CREATE ROLE r2, r1").await.unwrap_err();
    c.query_drop("CREATE ROLE IF NOT EXISTS r1, r2")
        .await
        .unwrap();

    let gone = c.query_drop("DROP ROLE nothere").await.unwrap_err();
    assert_eq!(
        code(gone),
        (1396, "Operation DROP ROLE failed for 'nothere'@'%'".into())
    );
    c.query_drop("DROP ROLE r2, nothere").await.unwrap_err();
    c.query_drop("DROP ROLE IF EXISTS r1, r2, nothere")
        .await
        .unwrap();
}

/// `CREATE [ALGORITHM=...] [DEFINER=...] [SQL SECURITY ...] VIEW`, as mysqldump
/// writes it, was refused by the parser, and so was `CREATE DEFINER=...` on a
/// procedure or trigger. A view now runs as its recorded definer -- whose
/// privileges are checked when it is a stored account -- or, `SQL SECURITY
/// INVOKER`, as whoever queries it; `CURRENT_USER()` inside follows; and a
/// refusal is MySQL's 1356, naming the view. Each case as MySQL 8.4 answers it.
#[tokio::test]
async fn view_definer_and_sql_security_are_honoured() {
    let srv = TestServer::start().await;
    let mut root = srv.conn().await;
    for sql in [
        "CREATE TABLE vs_docs (id INT PRIMARY KEY)",
        "INSERT INTO vs_docs VALUES (1), (2)",
        "CREATE TABLE vs_pub (id INT PRIMARY KEY)",
        "INSERT INTO vs_pub VALUES (7)",
        "CREATE USER vs_alice IDENTIFIED BY 'Passw0rd!x'",
        "CREATE USER vs_app IDENTIFIED BY 'Passw0rd!x'",
        "GRANT SELECT ON elyra.vs_pub TO vs_app",
        "CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW vs_def AS \
         SELECT id, CURRENT_USER() AS cu FROM vs_docs",
        "CREATE SQL SECURITY INVOKER VIEW vs_inv AS SELECT id, CURRENT_USER() AS cu FROM vs_docs",
        // A definer without the right to what the view reads.
        "CREATE DEFINER=`vs_app`@`%` VIEW vs_app_docs AS SELECT id FROM vs_docs",
        "CREATE DEFINER='vs_app'@'%' VIEW vs_app_pub AS SELECT id, CURRENT_USER() AS cu FROM vs_pub",
        "CREATE DEFINER=`root`@`%` PROCEDURE vs_proc() BEGIN SELECT 1; END",
        "CREATE DEFINER=`root`@`%` TRIGGER vs_trig BEFORE INSERT ON vs_pub FOR EACH ROW SET NEW.id = NEW.id",
    ] {
        root.query_drop(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    for view in ["vs_def", "vs_inv", "vs_app_docs", "vs_app_pub"] {
        root.query_drop(format!("GRANT SELECT ON elyra.{view} TO vs_alice"))
            .await
            .unwrap();
    }

    let mut alice = srv.conn_as("vs_alice", "Passw0rd!x").await;
    let def: Vec<(i64, String)> = alice
        .query("SELECT * FROM vs_def ORDER BY id")
        .await
        .unwrap();
    assert_eq!(def, vec![(1, "root@%".into()), (2, "root@%".into())]);
    let app_pub: Vec<(i64, String)> = alice.query("SELECT * FROM vs_app_pub").await.unwrap();
    assert_eq!(app_pub, vec![(7, "vs_app@%".into())]);
    for view in ["vs_inv", "vs_app_docs"] {
        match alice.query_drop(format!("SELECT * FROM {view}")).await {
            Err(mysql_async::Error::Server(e)) => {
                assert_eq!(e.code, 1356, "{view}: {}", e.message);
                assert!(e.message.contains(view), "{}", e.message);
                assert!(!e.message.contains("vs_docs"), "{}", e.message);
            }
            other => panic!("{view}: expected 1356, got {other:?}"),
        }
    }

    let views: Vec<(String, String, String)> = root
        .query(
            "SELECT TABLE_NAME, DEFINER, SECURITY_TYPE FROM information_schema.VIEWS \
             WHERE TABLE_NAME LIKE 'vs\\_%' ORDER BY TABLE_NAME",
        )
        .await
        .unwrap();
    assert_eq!(
        views,
        vec![
            ("vs_app_docs".into(), "vs_app@%".into(), "DEFINER".into()),
            ("vs_app_pub".into(), "vs_app@%".into(), "DEFINER".into()),
            ("vs_def".into(), "root@%".into(), "DEFINER".into()),
            ("vs_inv".into(), "root@%".into(), "INVOKER".into()),
        ]
    );

    // An invoker who can read the table can read the view, as themselves.
    root.query_drop("GRANT SELECT ON elyra.vs_docs TO vs_alice")
        .await
        .unwrap();
    let mut alice = srv.conn_as("vs_alice", "Passw0rd!x").await;
    let inv: Vec<(i64, String)> = alice
        .query("SELECT * FROM vs_inv ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        inv,
        vec![(1, "vs_alice@%".into()), (2, "vs_alice@%".into())]
    );
}

/// MySQL runs the body of a `/*!NNNNN ... */` version comment when the server
/// is at least version NNNNN. mysqldump writes every view, and the header of
/// every trigger, this way; they used to be skipped as comments, so a restored
/// dump had no views and no error said so.
#[tokio::test]
async fn version_comments_run_up_to_the_server_version() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE vc_t (id INT PRIMARY KEY, a INT)",
        "INSERT INTO vc_t VALUES (1, 10), (2, 20)",
        // As mysqldump writes a view.
        "/*!50001 CREATE ALGORITHM=UNDEFINED */\n\
         /*!50013 DEFINER=`root`@`%` SQL SECURITY DEFINER */\n\
         /*!50001 VIEW `vc_v` AS select `vc_t`.`id` AS `id` from `vc_t` where (`vc_t`.`a` > 15) */",
        // ...and a trigger.
        "/*!50003 CREATE*/ /*!50017 DEFINER=`root`@`%`*/ /*!50003 TRIGGER `vc_trig` BEFORE INSERT \
         ON `vc_t` FOR EACH ROW SET NEW.a = NEW.a + 1 */",
        "/*!40101 SET @vc = 7 */",
        // A later version's body stays a comment.
        "/*!90000 SET @vc = 9 */",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let ids: Vec<i64> = c.query("SELECT id FROM vc_v").await.unwrap();
    assert_eq!(ids, vec![2]);
    c.query_drop("INSERT INTO vc_t VALUES (3, 30)")
        .await
        .unwrap();
    let a: Option<i64> = c
        .query_first("SELECT a FROM vc_t WHERE id = 3")
        .await
        .unwrap();
    assert_eq!(
        a,
        Some(31),
        "the trigger in the version comment was created"
    );
    let v: Option<i64> = c.query_first("SELECT @vc").await.unwrap();
    assert_eq!(v, Some(7));
    let both: Option<i64> = c
        .query_first("SELECT 1 /*!50001 + 1 */ /*!90000 + 100 */")
        .await
        .unwrap();
    assert_eq!(both, Some(2));
}

/// `FROM (a JOIN b ON ...)`: MySQL stores every view with a join in this form
/// and mysqldump writes it back, so a restored view with a join failed to be
/// created ("unknown column"), and so did any query written that way. The
/// nesting is taken out where that keeps the result; each answer is MySQL
/// 8.4's.
#[tokio::test]
async fn parenthesised_joins_are_read() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE pj_c (id INT PRIMARY KEY, name VARCHAR(20))",
        "CREATE TABLE pj_o (id INT PRIMARY KEY, cid INT, total INT)",
        "CREATE TABLE pj_s (oid INT PRIMARY KEY, ship VARCHAR(10))",
        "INSERT INTO pj_c VALUES (1, 'a'), (2, 'b'), (3, 'nobody')",
        "INSERT INTO pj_o VALUES (1, 1, 10), (2, 1, 20), (3, 2, 5), (4, 9, 1)",
        "INSERT INTO pj_s VALUES (1, 'x'), (3, 'y')",
        // As MySQL stores it, and mysqldump writes it.
        "CREATE VIEW pj_v AS select `x`.`name` AS `name`,sum(`y`.`total`) AS `total` \
         from (`pj_c` `x` join `pj_o` `y` on((`y`.`cid` = `x`.`id`))) group by `x`.`name`",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let totals: Vec<(String, i64)> = c
        .query("SELECT name, total FROM pj_v ORDER BY name")
        .await
        .unwrap();
    assert_eq!(totals, vec![("a".into(), 30), ("b".into(), 5)]);

    // Compared as a set: the order of rows after a padded LEFT JOIN row is a
    // separate matter.
    let mut left: Vec<(String, Option<i64>)> = c
        .query(
            "SELECT x.name, y.id FROM ((pj_c x LEFT JOIN pj_o y ON y.cid = x.id) \
             JOIN pj_c w ON w.id = x.id)",
        )
        .await
        .unwrap();
    left.sort();
    assert_eq!(
        left,
        vec![
            ("a".into(), Some(1)),
            ("a".into(), Some(2)),
            ("b".into(), Some(3)),
            ("nobody".into(), None)
        ]
    );
    // On the right of an inner join, holding only inner joins.
    let right: Vec<(String, i64)> = c
        .query("SELECT x.name, y.total FROM pj_c x JOIN (pj_o y JOIN pj_s z ON z.oid = y.id) ON y.cid = x.id ORDER BY y.id")
        .await
        .unwrap();
    assert_eq!(right, vec![("a".into(), 10), ("b".into(), 5)]);
    // After a comma.
    let comma: Vec<i64> = c
        .query("SELECT y.id FROM pj_c x, (pj_o y JOIN pj_s z ON z.oid = y.id) WHERE x.id = y.cid ORDER BY y.id")
        .await
        .unwrap();
    assert_eq!(comma, vec![1, 3]);
}

/// The session statements mysqldump writes around every table and view, each
/// as MySQL 8.4 answers it. `SET a = ..., b = ...` ran only its first
/// assignment, so `SQL_MODE='NO_AUTO_VALUE_ON_ZERO'` was never set and a row
/// with id 0 was renumbered on restore; the character-set variables, `sql_notes`
/// and `unique_checks` were refused, and so was `ALTER TABLE ... DISABLE KEYS`.
#[tokio::test]
async fn mysqldump_session_statements_run() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE md_ai (id INT AUTO_INCREMENT PRIMARY KEY, v VARCHAR(10))",
        "SET @OLD_SQL_MODE=@@SQL_MODE, SQL_MODE='NO_AUTO_VALUE_ON_ZERO'",
        "SET @OLD_UNIQUE_CHECKS=@@UNIQUE_CHECKS, UNIQUE_CHECKS=0",
        "SET @OLD_SQL_NOTES=@@SQL_NOTES, SQL_NOTES=0",
        "SET @saved_cs_client = @@character_set_client",
        "SET character_set_client = utf8mb4",
        "SET character_set_results = utf8mb4",
        "SET collation_connection = utf8mb4_0900_ai_ci",
        "ALTER TABLE `md_ai` DISABLE KEYS",
        "INSERT INTO md_ai VALUES (0, 'zero'), (5, 'five')",
        "ALTER TABLE `md_ai` ENABLE KEYS",
        "SET character_set_client = @saved_cs_client",
        "SET SQL_MODE=@OLD_SQL_MODE",
        "SET UNIQUE_CHECKS=@OLD_UNIQUE_CHECKS",
        "SET SQL_NOTES=@OLD_SQL_NOTES",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let rows: Vec<(i64, String)> = c
        .query("SELECT id, v FROM md_ai ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(0, "zero".into()), (5, "five".into())]);
    let mode: String = c.query_first("SELECT @@sql_mode").await.unwrap().unwrap();
    assert_eq!(
        mode,
        "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION"
    );

    // Every right-hand side reads the variables as they were before the list.
    c.query_drop("SET @x = 5").await.unwrap();
    c.query_drop("SET @x = 1, @y = @x, @z = 'a,b'")
        .await
        .unwrap();
    let xyz: (i64, i64, String) = c.query_first("SELECT @x, @y, @z").await.unwrap().unwrap();
    assert_eq!(xyz, (1, 5, "a,b".into()));

    match c.query_drop("ALTER TABLE md_missing DISABLE KEYS").await {
        Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1146, "{}", e.message),
        other => panic!("expected 1146, got {other:?}"),
    }

    // mysqldump drops every routine before creating it. A missing one is
    // nothing to do with IF EXISTS, and MySQL's 1305 without.
    c.query_drop("DROP FUNCTION IF EXISTS `md_fn`")
        .await
        .unwrap();
    c.query_drop("DROP PROCEDURE IF EXISTS `md_proc`")
        .await
        .unwrap();
    for (sql, text) in [
        ("DROP FUNCTION md_fn", "FUNCTION elyra.md_fn does not exist"),
        (
            "DROP PROCEDURE md_proc",
            "PROCEDURE elyra.md_proc does not exist",
        ),
        ("CALL md_proc()", "PROCEDURE elyra.md_proc does not exist"),
    ] {
        match c.query_drop(sql).await {
            Err(mysql_async::Error::Server(e)) => {
                assert_eq!((e.code, e.message.as_str()), (1305, text), "{sql}")
            }
            other => panic!("{sql}: expected 1305, got {other:?}"),
        }
    }
}

/// `information_schema.TABLES` and `SHOW TABLE STATUS` left views out, though
/// `SHOW FULL TABLES` listed them: a tool that read the catalog to find a view,
/// or counted what a schema holds, found nothing. A view is now listed as MySQL
/// 8.4 lists it -- `TABLE_TYPE` `VIEW`, the comment `VIEW`, and NULL for what
/// only stored tables have.
#[tokio::test]
async fn views_are_listed_in_information_schema_tables() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE ist_t (id INT PRIMARY KEY AUTO_INCREMENT, name VARCHAR(20))",
        "CREATE VIEW ist_v AS SELECT id, name FROM ist_t",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let listed: Vec<(String, String)> = c
        .query(
            "SELECT TABLE_NAME, TABLE_TYPE FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME LIKE 'ist\\_%' ORDER BY TABLE_NAME",
        )
        .await
        .unwrap();
    assert_eq!(
        listed,
        vec![
            ("ist_t".into(), "BASE TABLE".into()),
            ("ist_v".into(), "VIEW".into())
        ]
    );
    type Row = (
        Option<String>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        String,
        Option<String>,
        Option<i64>,
        Option<String>,
    );
    let view: Option<Row> = c
        .query_first(
            "SELECT ENGINE, TABLE_ROWS, DATA_LENGTH, INDEX_LENGTH, TABLE_COMMENT, \
             TABLE_COLLATION, AUTO_INCREMENT, CREATE_OPTIONS \
             FROM information_schema.TABLES WHERE TABLE_NAME = 'ist_v'",
        )
        .await
        .unwrap();
    assert_eq!(
        view,
        Some((None, None, None, None, "VIEW".into(), None, None, None))
    );

    let status: Vec<mysql_async::Row> = c.query("SHOW TABLE STATUS LIKE 'ist%'").await.unwrap();
    let summary: Vec<(String, Option<String>, Option<String>)> = status
        .iter()
        .map(|r| (r.get(0).unwrap(), r.get(1).unwrap(), r.get(17).unwrap()))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("ist_t".into(), Some("InnoDB".into()), Some(String::new())),
            ("ist_v".into(), None, Some("VIEW".into())),
        ]
    );
}

/// A view's columns were described nowhere: `information_schema.COLUMNS` left
/// them out and `SHOW COLUMNS FROM <view>` was 1146, so a tool that lists a
/// view's columns -- an ORM's introspection, a GUI's schema tree, mysqldump --
/// found none. They are now described as MySQL 8.4 describes them, without
/// reading a row: a table's column as it is declared, NULL on the padded side
/// of an outer join, and a computed one typed as MySQL types it. Every row is
/// MySQL's.
#[tokio::test]
async fn view_columns_are_described() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE vc_t (id INT PRIMARY KEY AUTO_INCREMENT, name VARCHAR(20) NOT NULL, \
         code CHAR(3), amt DECIMAL(10,2) NOT NULL DEFAULT 0.00)",
        "CREATE TABLE vc_u (id INT PRIMARY KEY, tid INT NOT NULL, label VARCHAR(30) NOT NULL)",
        "CREATE TABLE vc_gone (id INT PRIMARY KEY)",
        "CREATE VIEW vc_left AS SELECT t.id, t.name AS n, u.label FROM vc_t t \
         LEFT JOIN vc_u u ON u.tid = t.id",
        "CREATE VIEW vc_expr AS SELECT id + 1 AS nxt, amt * 2 AS dbl, CONCAT(name, code) AS cc, \
         'x' AS lit, COALESCE(code, name) AS co FROM vc_t",
        "CREATE VIEW vc_agg AS SELECT name, COUNT(*) AS n, SUM(amt) AS s, AVG(id) AS a \
         FROM vc_t GROUP BY name",
        "CREATE VIEW vc_union AS SELECT id, name FROM vc_t UNION SELECT id, label FROM vc_u",
        "CREATE VIEW vc_nested (k, v) AS SELECT id, amt FROM vc_t",
        "CREATE VIEW vc_star AS SELECT * FROM vc_nested",
        "CREATE VIEW vc_broken AS SELECT id FROM vc_gone",
        "DROP TABLE vc_gone",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    type Described = (String, String, String, Option<String>);
    let show = |rows: Vec<mysql_async::Row>| -> Vec<Described> {
        rows.into_iter()
            .map(|r| {
                (
                    r.get(0).unwrap(),
                    r.get(1).unwrap(),
                    r.get(2).unwrap(),
                    r.get(4).unwrap(),
                )
            })
            .collect()
    };
    let d = |field: &str, ty: &str, null: &str, default: Option<&str>| -> Described {
        (
            field.into(),
            ty.into(),
            null.into(),
            default.map(Into::into),
        )
    };
    for (view, want) in [
        (
            "vc_left",
            vec![
                d("id", "int", "NO", Some("0")),
                d("n", "varchar(20)", "NO", None),
                d("label", "varchar(30)", "YES", None),
            ],
        ),
        (
            "vc_expr",
            vec![
                d("nxt", "bigint", "NO", Some("0")),
                d("dbl", "decimal(11,2)", "NO", Some("0.00")),
                d("cc", "varchar(23)", "YES", None),
                d("lit", "varchar(1)", "NO", Some("")),
                d("co", "varchar(20)", "NO", Some("")),
            ],
        ),
        (
            "vc_agg",
            vec![
                d("name", "varchar(20)", "NO", None),
                d("n", "bigint", "NO", Some("0")),
                d("s", "decimal(32,2)", "YES", None),
                d("a", "decimal(14,4)", "YES", None),
            ],
        ),
        (
            "vc_union",
            vec![
                d("id", "int", "NO", Some("0")),
                d("name", "varchar(30)", "NO", Some("")),
            ],
        ),
        (
            "vc_star",
            vec![
                d("k", "int", "NO", Some("0")),
                d("v", "decimal(10,2)", "NO", Some("0.00")),
            ],
        ),
    ] {
        let got = show(c.query(format!("SHOW COLUMNS FROM {view}")).await.unwrap());
        assert_eq!(got, want, "SHOW COLUMNS FROM {view}");
        let described = show(c.query(format!("DESCRIBE {view}")).await.unwrap());
        assert_eq!(described, want, "DESCRIBE {view}");
    }

    let listed: Vec<(String, String, String, String)> = c
        .query(
            "SELECT TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE FROM information_schema.COLUMNS \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME IN ('vc_left', 'vc_broken') \
             ORDER BY TABLE_NAME, ORDINAL_POSITION",
        )
        .await
        .unwrap();
    // A view that no longer resolves is left out, as MySQL leaves it out.
    assert_eq!(
        listed,
        vec![
            ("vc_left".into(), "id".into(), "int".into(), "NO".into()),
            (
                "vc_left".into(),
                "n".into(),
                "varchar(20)".into(),
                "NO".into()
            ),
            (
                "vc_left".into(),
                "label".into(),
                "varchar(30)".into(),
                "YES".into()
            ),
        ]
    );
    match c.query_drop("SHOW COLUMNS FROM vc_broken").await {
        Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1356, "{e:?}"),
        other => panic!("expected 1356, got {other:?}"),
    }
}

/// Everything mysqldump 8.4 asks a server it dumps, as it asks it. The dump
/// stopped at its first statement, `SET SESSION
/// information_schema_stats_expiry=0`; past that, `SHOW CREATE TABLE` of a
/// view, `SHOW TRIGGERS`, `SHOW CREATE TRIGGER`, `SHOW CREATE PROCEDURE` and
/// the data query `SELECT /*!40001 SQL_NO_CACHE */ *` all failed, and `SHOW
/// PROCEDURE STATUS` was empty, so a dump would have left every procedure out.
/// Each answer is MySQL's.
#[tokio::test]
async fn mysqldump_can_dump_a_database() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE md_c (id INT PRIMARY KEY, name VARCHAR(20) NOT NULL)",
        "CREATE TABLE md_o (id INT PRIMARY KEY AUTO_INCREMENT, cid INT, total DECIMAL(10,2))",
        "CREATE TABLE md_log (id INT PRIMARY KEY AUTO_INCREMENT, msg VARCHAR(50))",
        "INSERT INTO md_c VALUES (1, 'Ada'), (2, 'Bo')",
        "CREATE TRIGGER md_o_ai AFTER INSERT ON md_o FOR EACH ROW \
         INSERT INTO md_log (msg) VALUES (CONCAT('order ', NEW.id))",
        "CREATE SQL SECURITY INVOKER VIEW md_v AS SELECT id, name FROM md_c WHERE id > 0",
        // Into a table without a trigger: a CALL whose INSERT fires one
        // nests deeper than the expression guard allows on a debug build's
        // 2 MiB stack.
        "CREATE PROCEDURE md_add(IN cust INT, IN amount DECIMAL(10,2), INOUT n INT)\n\
         BEGIN INSERT INTO md_log (msg) VALUES (CONCAT(cust, ': ', amount)); SET n = n + 1; END",
        // What mysqldump sets before anything else, and before every table.
        "/*!80000 SET SESSION information_schema_stats_expiry=0 */",
        "SET SESSION NET_READ_TIMEOUT= 86400, SESSION NET_WRITE_TIMEOUT= 86400",
        "SET SQL_QUOTE_SHOW_CREATE=1",
        "SET SESSION character_set_results = 'binary'",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    // Tablespaces: there are none.
    let files: Vec<mysql_async::Row> = c
        .query(
            "SELECT DISTINCT TABLESPACE_NAME, FILE_NAME, LOGFILE_GROUP_NAME, EXTENT_SIZE, \
             INITIAL_SIZE, ENGINE FROM INFORMATION_SCHEMA.FILES WHERE FILE_TYPE = 'DATAFILE' \
             AND TABLESPACE_NAME IN (SELECT DISTINCT TABLESPACE_NAME FROM \
             INFORMATION_SCHEMA.PARTITIONS WHERE TABLE_SCHEMA IN ('elyra')) \
             ORDER BY TABLESPACE_NAME, LOGFILE_GROUP_NAME",
        )
        .await
        .unwrap();
    assert!(files.is_empty());

    // A view answers SHOW CREATE TABLE as SHOW CREATE VIEW does.
    for sql in ["SHOW CREATE TABLE `md_v`", "SHOW CREATE VIEW md_v"] {
        let row: (String, String, String, String) = c.query_first(sql).await.unwrap().unwrap();
        assert_eq!(
            row,
            (
                "md_v".into(),
                "CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY INVOKER VIEW `md_v` \
                 AS SELECT id, name FROM md_c WHERE id > 0"
                    .into(),
                "utf8mb4".into(),
                "utf8mb4_0900_ai_ci".into(),
            ),
            "{sql}"
        );
    }
    match c.query_drop("SHOW CREATE VIEW md_c").await {
        Err(mysql_async::Error::Server(e)) => {
            assert_eq!(
                (e.code, e.message.as_str()),
                (1347, "'elyra.md_c' is not VIEW")
            )
        }
        other => panic!("expected 1347, got {other:?}"),
    }

    // The data, read the way mysqldump reads it.
    let rows: Vec<(i64, String)> = c
        .query("SELECT /*!40001 SQL_NO_CACHE */ * FROM `md_c`")
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, "Ada".into()), (2, "Bo".into())]);

    // Triggers: LIKE matches the table they are on.
    let triggers: Vec<mysql_async::Row> = c.query("SHOW TRIGGERS LIKE 'md\\_o'").await.unwrap();
    assert_eq!(triggers.len(), 1);
    let t = &triggers[0];
    let text = |i: usize| -> Option<String> { t.get(i).unwrap() };
    assert_eq!(
        (1..=10).filter(|&i| i != 5).map(text).collect::<Vec<_>>(),
        [
            "INSERT",
            "md_o",
            "INSERT INTO md_log (msg) VALUES (CONCAT('order ', NEW.id))",
            "AFTER",
            "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION",
            "root@%",
            "utf8mb4",
            "utf8mb4_0900_ai_ci",
            "utf8mb4_0900_ai_ci",
        ]
        .map(|s| Some(s.to_string()))
    );
    assert!(c
        .query::<mysql_async::Row, _>("SHOW TRIGGERS LIKE 'md\\_c'")
        .await
        .unwrap()
        .is_empty());
    let create: (String, String, String) = c
        .query_first("SHOW CREATE TRIGGER `md_o_ai`")
        .await
        .unwrap()
        .map(|r: mysql_async::Row| (r.get(0).unwrap(), r.get(1).unwrap(), r.get(2).unwrap()))
        .unwrap();
    assert_eq!(
        create,
        (
            "md_o_ai".into(),
            "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION".into(),
            "CREATE DEFINER=`root`@`%` TRIGGER `md_o_ai` AFTER INSERT ON `md_o` FOR EACH ROW \
             INSERT INTO md_log (msg) VALUES (CONCAT('order ', NEW.id))"
                .into(),
        )
    );
    match c.query_drop("SHOW CREATE TRIGGER md_nope").await {
        Err(mysql_async::Error::Server(e)) => {
            assert_eq!(
                (e.code, e.message.as_str()),
                (1360, "Trigger does not exist")
            )
        }
        other => panic!("expected 1360, got {other:?}"),
    }

    // Routines: the procedure is listed, and given back with its types.
    let listed: Vec<(String, String, String, String)> = c
        .query("SHOW PROCEDURE STATUS WHERE Db = 'elyra'")
        .await
        .unwrap()
        .into_iter()
        .map(|r: mysql_async::Row| {
            (
                r.get(0).unwrap(),
                r.get(1).unwrap(),
                r.get(2).unwrap(),
                r.get(4).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        vec![(
            "elyra".into(),
            "md_add".into(),
            "PROCEDURE".into(),
            "root@%".into()
        )]
    );
    assert!(c
        .query::<mysql_async::Row, _>("SHOW PROCEDURE STATUS WHERE Db = 'other'")
        .await
        .unwrap()
        .is_empty());
    assert!(c
        .query::<mysql_async::Row, _>("SHOW FUNCTION STATUS WHERE Db = 'elyra'")
        .await
        .unwrap()
        .is_empty());
    let create: String = c
        .query_first("SHOW CREATE PROCEDURE `md_add`")
        .await
        .unwrap()
        .map(|r: mysql_async::Row| r.get(2).unwrap())
        .unwrap();
    assert_eq!(
        create,
        "CREATE DEFINER=`root`@`%` PROCEDURE `md_add`(IN cust INT, IN amount DECIMAL(10,2), \
         INOUT n INT)\nBEGIN INSERT INTO md_log (msg) VALUES (CONCAT(cust, ': ', amount)); \
         SET n = n + 1; END"
    );
    // A parameter type with a comma in it no longer splits the parameters.
    c.query_drop("SET @n = 5").await.unwrap();
    c.query_drop("CALL md_add(1, 12.34, @n)").await.unwrap();
    let after: (i64, String) = c
        .query_first("SELECT @n, (SELECT msg FROM md_log ORDER BY id DESC LIMIT 1)")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after, (6, "1: 12.34".into()));
    match c.query_drop("SHOW CREATE FUNCTION md_add").await {
        Err(mysql_async::Error::Server(e)) => {
            assert_eq!(
                (e.code, e.message.as_str()),
                (1305, "FUNCTION md_add does not exist")
            )
        }
        other => panic!("expected 1305, got {other:?}"),
    }

    // Statistics come back as the ANALYZE that collects them again.
    c.query_drop("ANALYZE TABLE md_c").await.unwrap();
    let stats: Vec<(String, i64)> = c
        .query(
            "SELECT COLUMN_NAME, JSON_EXTRACT(HISTOGRAM, '$.\"number-of-buckets-specified\"') \
             FROM information_schema.COLUMN_STATISTICS \
             WHERE SCHEMA_NAME = 'elyra' AND TABLE_NAME = 'md_c' ORDER BY COLUMN_NAME",
        )
        .await
        .unwrap();
    assert_eq!(stats, vec![("id".into(), 32), ("name".into(), 32)]);
    c.query_drop("/*!80002 ANALYZE TABLE `md_c` UPDATE HISTOGRAM ON `name` WITH 32 BUCKETS */")
        .await
        .unwrap();

    // --databases, and --lock-all-tables.
    let db: (String, String) = c
        .query_first("SHOW CREATE DATABASE IF NOT EXISTS `elyra`")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        db.1,
        "CREATE DATABASE /*!32312 IF NOT EXISTS*/ `elyra` /*!40100 DEFAULT CHARACTER SET \
         utf8mb4 COLLATE utf8mb4_0900_ai_ci */ /*!80016 DEFAULT ENCRYPTION='N' */"
    );
    for sql in [
        db.1.as_str(),
        "FLUSH /*!40101 LOCAL */ TABLES",
        "FLUSH TABLES WITH READ LOCK",
        "UNLOCK TABLES",
        "FLUSH PRIVILEGES",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    assert!(c
        .query::<mysql_async::Row, _>("SHOW EVENTS")
        .await
        .unwrap()
        .is_empty());
}

/// The table statements a dump consists of, in MySQL's spelling, read back
/// the way they were written. A name with a backtick in it was written with
/// the backtick unescaped, which no server could read; `ALTER TABLE ...
/// DISABLE KEYS` did not take a name with a space; and a partition bound
/// followed by `ENGINE = InnoDB`, as every MySQL dump writes it, was lost,
/// which made the partition MAXVALUE.
#[tokio::test]
async fn tables_are_written_as_they_are_read() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE `md w` (`a``b` INT PRIMARY KEY, `select` VARCHAR(5))",
        "ALTER TABLE `md w` DISABLE KEYS",
        "INSERT INTO `md w` VALUES (1, 'x')",
        "ALTER TABLE `md w` ENABLE KEYS",
        "CREATE TABLE `md_p` (`id` int NOT NULL, PRIMARY KEY (`id`)) \
         ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci\n\
         /*!50100 PARTITION BY RANGE (`id`)\n\
         (PARTITION p0 VALUES LESS THAN (10) ENGINE = InnoDB,\n \
         PARTITION p1 VALUES LESS THAN MAXVALUE ENGINE = InnoDB) */",
        "CREATE TABLE md_l (id INT PRIMARY KEY) partition by list (id) \
         (partition a values in (1,2), partition b values in (3))",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let ddl: (String, String) = c
        .query_first("SHOW CREATE TABLE `md w`")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ddl.1,
        "CREATE TABLE `md w` (\n  `a``b` int NOT NULL,\n  `select` varchar(5) DEFAULT NULL,\n  \
         PRIMARY KEY (`a``b`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"
    );
    let parts: Vec<(String, String, i64, String, Option<String>)> = c
        .query(
            "SELECT TABLE_NAME, PARTITION_NAME, PARTITION_ORDINAL_POSITION, PARTITION_EXPRESSION, \
             PARTITION_DESCRIPTION FROM information_schema.PARTITIONS \
             WHERE TABLE_SCHEMA = 'elyra' ORDER BY TABLE_NAME, PARTITION_ORDINAL_POSITION",
        )
        .await
        .unwrap();
    let p =
        |t: &str, n: &str, i: i64, d: &str| (t.into(), n.into(), i, "`id`".into(), Some(d.into()));
    assert_eq!(
        parts,
        vec![
            p("md_l", "a", 1, "1,2"),
            p("md_l", "b", 2, "3"),
            p("md_p", "p0", 1, "10"),
            p("md_p", "p1", 2, "MAXVALUE"),
        ]
    );
    let ddl: (String, String) = c
        .query_first("SHOW CREATE TABLE md_p")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ddl.1,
        "CREATE TABLE `md_p` (\n  `id` int NOT NULL,\n  PRIMARY KEY (`id`)\n) \
         ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci\n\
         /*!50100 PARTITION BY RANGE (`id`)\n\
         (PARTITION p0 VALUES LESS THAN (10) ENGINE = InnoDB,\n \
         PARTITION p1 VALUES LESS THAN MAXVALUE ENGINE = InnoDB) */"
    );
}

/// mysqldump writes every BLOB value as `_binary '...'` with the bytes as
/// they are, which are seldom UTF-8. The introducer was refused, and a query
/// that was not UTF-8 ended the connection. The literal is now read as the
/// bytes it holds; bytes that are not UTF-8 anywhere else are MySQL's 1300,
/// and the connection stays.
#[tokio::test]
async fn blob_values_as_mysqldump_writes_them() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE md_b (id INT PRIMARY KEY, b BLOB)")
        .await
        .unwrap();
    let mut insert: Vec<u8> =
        b"INSERT INTO md_b VALUES (1,_binary '\\0\xff\x10'),(2,_binary 'it''s \xfe\\\\'),".to_vec();
    insert.extend_from_slice(b"(3,_binary 'plain'),(4,_binary ''),(5,X'DEADBEEF')");
    c.query_drop(insert.as_slice()).await.unwrap();
    let rows: Vec<(i64, String)> = c
        .query("SELECT id, HEX(b) FROM md_b ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, "00FF10".into()),
            (2, "6974277320FE5C".into()),
            (3, "706C61696E".into()),
            (4, "".into()),
            (5, "DEADBEEF".into()),
        ]
    );
    let text: String = c
        .query_first("SELECT _utf8mb4 'æøå'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(text, "æøå");
    match c.query_drop(&b"SELECT 1 \xff"[..]).await {
        Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1300, "{}", e.message),
        other => panic!("expected 1300, got {other:?}"),
    }
    let still: i64 = c.query_first("SELECT 7").await.unwrap().unwrap();
    assert_eq!(still, 7);
}

/// `UPDATE IGNORE` failed with "no such table: IGNORE" (the parser read the
/// keyword as the table), and a multi-table `UPDATE ... JOIN ... SET` wrote
/// duplicate unique values, orphaned child rows, skipped `ON UPDATE CASCADE`,
/// CHECK constraints and triggers. A single-table UPDATE checked its keys
/// against the stored rows as a set, so `SET id = id + 1 ORDER BY id DESC` was
/// refused. NOT NULL, CHECK, ENUM and parent-row errors answered 1105 or 1452.
/// Every expectation below is MySQL 8.4's.
#[tokio::test]
async fn update_ignore_and_multi_table_update_follow_mysql() {
    const UK: &[&str] = &[
        "CREATE TABLE t (id INT PRIMARY KEY, x INT, UNIQUE KEY ux (x))",
        "INSERT INTO t VALUES (1,1),(2,2),(3,3)",
    ];
    const NN: &[&str] = &[
        "CREATE TABLE t (id INT PRIMARY KEY, n INT NOT NULL, s VARCHAR(4) NOT NULL, ti TINYINT)",
        "INSERT INTO t VALUES (1,5,'ab',1)",
    ];
    const CK: &[&str] = &[
        "CREATE TABLE t (id INT PRIMARY KEY, x INT, CHECK (x < 10))",
        "INSERT INTO t VALUES (1,1),(2,2),(3,8)",
    ];
    const EN: &[&str] = &[
        "CREATE TABLE t (id INT PRIMARY KEY, x ENUM('a','b'))",
        "INSERT INTO t VALUES (1,'a')",
    ];
    const FK: &[&str] = &[
        "CREATE TABLE p (id INT PRIMARY KEY, x INT, CHECK (x < 100))",
        "INSERT INTO p VALUES (1,1),(2,2),(3,3)",
        "CREATE TABLE c (id INT PRIMARY KEY, x INT, FOREIGN KEY (x) REFERENCES p(id))",
        "INSERT INTO c VALUES (1,1),(2,2)",
    ];
    const FK_CASCADE: &[&str] = &[
        "CREATE TABLE p (id INT PRIMARY KEY, x INT, CHECK (x < 100))",
        "INSERT INTO p VALUES (1,1),(2,2),(3,3)",
        "CREATE TABLE c (id INT PRIMARY KEY, x INT, FOREIGN KEY (x) REFERENCES p(id) ON UPDATE CASCADE)",
        "INSERT INTO c VALUES (1,1),(2,2)",
    ];
    const AB: &[&str] = &[
        "CREATE TABLE a (id INT PRIMARY KEY, x INT UNIQUE)",
        "INSERT INTO a VALUES (1,1),(2,2),(3,3)",
        "CREATE TABLE b (id INT PRIMARY KEY, x INT)",
        "INSERT INTO b VALUES (1,2),(2,5),(3,5)",
    ];
    const TR: &[&str] = &[
        "CREATE TABLE a (id INT PRIMARY KEY, x INT UNIQUE)",
        "INSERT INTO a VALUES (1,1),(2,2),(3,3)",
        "CREATE TABLE b (id INT PRIMARY KEY, x INT)",
        "INSERT INTO b VALUES (1,2),(2,5),(3,5)",
        "CREATE TABLE log (m VARCHAR(10))",
        "CREATE TRIGGER au AFTER UPDATE ON a FOR EACH ROW INSERT INTO log VALUES (CONCAT('a', NEW.id))",
    ];
    const T: &str = "SELECT GROUP_CONCAT(CONCAT_WS(':', id, x) ORDER BY id SEPARATOR ' ') FROM t";
    const N: &str = "SELECT CONCAT_WS(':', id, n, s, ti) FROM t";
    const P: &str = "SELECT GROUP_CONCAT(CONCAT_WS(':', id, x) ORDER BY id SEPARATOR ' ') FROM p";
    const C: &str = "SELECT GROUP_CONCAT(CONCAT_WS(':', id, x) ORDER BY id SEPARATOR ' ') FROM c";
    const A: &str = "SELECT GROUP_CONCAT(CONCAT_WS(':', id, x) ORDER BY id SEPARATOR ' ') FROM a";
    const PC: &str = "SELECT GROUP_CONCAT(CONCAT_WS(':', id, x) ORDER BY id SEPARATOR ' ') FROM p \
         UNION ALL SELECT GROUP_CONCAT(CONCAT_WS(':', id, x) ORDER BY id SEPARATOR ' ') FROM c";
    const AB_ROWS: &str =
        "SELECT GROUP_CONCAT(CONCAT_WS(':', id, x) ORDER BY id SEPARATOR ' ') FROM a \
         UNION ALL SELECT GROUP_CONCAT(CONCAT_WS(':', id, x) ORDER BY id SEPARATOR ' ') FROM b";
    const LOG: &str = "SELECT GROUP_CONCAT(m ORDER BY m SEPARATOR ' ') FROM log";

    // (setup, statement, affected rows or error code, check, rows after)
    type Case = (
        &'static [&'static str],
        &'static str,
        Result<u64, u16>,
        &'static str,
        &'static str,
    );
    let cases: &[Case] = &[
        (UK, "UPDATE IGNORE t SET x=x+1", Ok(1), T, "1:1 2:2 3:4"),
        (
            UK,
            "UPDATE IGNORE t SET x=x+1 ORDER BY id DESC",
            Ok(3),
            T,
            "1:2 2:3 3:4",
        ),
        (
            UK,
            "UPDATE t SET x=x+1 ORDER BY id DESC",
            Ok(3),
            T,
            "1:2 2:3 3:4",
        ),
        (UK, "UPDATE t SET x=x+1", Err(1062), T, "1:1 2:2 3:3"),
        (UK, "UPDATE IGNORE t SET id=id+1", Ok(1), T, "1:1 2:2 4:3"),
        (
            UK,
            "UPDATE t SET id=id+1 ORDER BY id DESC",
            Ok(3),
            T,
            "2:1 3:2 4:3",
        ),
        (UK, "UPDATE t SET id=5 WHERE id=1", Ok(1), T, "2:2 3:3 5:1"),
        (
            UK,
            "UPDATE LOW_PRIORITY IGNORE t SET x=7",
            Ok(1),
            T,
            "1:7 2:2 3:3",
        ),
        (
            NN,
            "UPDATE IGNORE t SET n=NULL, s='toolong', ti=1000",
            Ok(1),
            N,
            "1:0:tool:127",
        ),
        (NN, "UPDATE t SET n=NULL", Err(1048), N, "1:5:ab:1"),
        (NN, "UPDATE t SET ti=1000", Err(1264), N, "1:5:ab:1"),
        (CK, "UPDATE IGNORE t SET x=x+5", Ok(2), T, "1:6 2:7 3:8"),
        (CK, "UPDATE t SET x=x+5", Err(3819), T, "1:1 2:2 3:8"),
        (EN, "UPDATE t SET x='z'", Err(1265), T, "1:a"),
        (EN, "UPDATE IGNORE t SET x='z'", Ok(1), T, "1:"),
        (
            FK,
            "UPDATE IGNORE c SET x=99 WHERE id=1",
            Ok(0),
            C,
            "1:1 2:2",
        ),
        (FK, "UPDATE IGNORE p SET id=id+10", Ok(1), P, "1:1 2:2 13:3"),
        (
            FK,
            "UPDATE p SET id=id+10 WHERE id=1",
            Err(1451),
            P,
            "1:1 2:2 3:3",
        ),
        (FK, "DELETE FROM p WHERE id=1", Err(1451), P, "1:1 2:2 3:3"),
        (
            FK,
            "UPDATE c JOIN p ON c.x=p.id SET c.x=99",
            Err(1452),
            C,
            "1:1 2:2",
        ),
        (
            FK,
            "UPDATE IGNORE p JOIN c ON c.x=p.id SET c.x=99, p.x=p.x+1",
            Ok(2),
            PC,
            "1:2 2:3 3:3 | 1:1 2:2",
        ),
        (
            FK,
            "INSERT IGNORE INTO c VALUES (3,9),(4,3)",
            Ok(1),
            C,
            "1:1 2:2 4:3",
        ),
        (
            FK_CASCADE,
            "UPDATE p JOIN c ON c.x=p.id SET p.id=p.id+10",
            Ok(2),
            C,
            "1:11 2:12",
        ),
        (
            FK,
            "UPDATE p JOIN c ON c.x=p.id SET p.x=500",
            Err(3819),
            P,
            "1:1 2:2 3:3",
        ),
        (
            AB,
            "UPDATE a JOIN b ON a.id=b.id SET a.x=b.x",
            Err(1062),
            A,
            "1:1 2:2 3:3",
        ),
        (
            AB,
            "UPDATE IGNORE a, b SET a.x=b.x, b.x=b.x+100 WHERE a.id=b.id",
            Ok(4),
            AB_ROWS,
            "1:1 2:5 3:3 | 1:102 2:105 3:105",
        ),
        (
            TR,
            "UPDATE a JOIN b ON a.id=b.id SET a.x=a.x+10",
            Ok(3),
            LOG,
            "a1 a2 a3",
        ),
    ];

    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for (setup, sql, want, check, want_rows) in cases {
        for drop in [
            "DROP TRIGGER IF EXISTS au",
            "DROP TABLE IF EXISTS c",
            "DROP TABLE IF EXISTS p",
            "DROP TABLE IF EXISTS a",
            "DROP TABLE IF EXISTS b",
            "DROP TABLE IF EXISTS t",
            "DROP TABLE IF EXISTS log",
        ] {
            c.query_drop(drop).await.unwrap();
        }
        for s in *setup {
            c.query_drop(*s)
                .await
                .unwrap_or_else(|e| panic!("{s}: {e}"));
        }
        let got = match c.query_drop(*sql).await {
            Ok(()) => Ok(c.affected_rows()),
            Err(mysql_async::Error::Server(e)) => Err(e.code),
            Err(e) => panic!("{sql}: {e}"),
        };
        assert_eq!(got, *want, "{sql}");
        let rows: Vec<Option<String>> = c.query(*check).await.unwrap();
        let rows = rows
            .into_iter()
            .map(|row| row.unwrap_or_default())
            .collect::<Vec<_>>()
            .join(" | ");
        assert_eq!(rows, *want_rows, "{sql}");
    }
}

/// A table's triggers belong to it, as in MySQL: `DROP TABLE` deleted the table
/// but kept its triggers, which then fired on (or broke) the next table created
/// under that name, and `RENAME TABLE` left them under the old name, so they
/// stopped firing on the renamed table and fired on its successor instead.
#[tokio::test]
async fn drop_and_rename_table_carry_their_triggers() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    async fn triggers(c: &mut mysql_async::Conn) -> String {
        let sql = "SELECT GROUP_CONCAT(CONCAT(trigger_name, '@', event_object_table) \
                   ORDER BY trigger_name) FROM information_schema.triggers \
                   WHERE trigger_schema = DATABASE()";
        c.query_first::<Option<String>, _>(sql)
            .await
            .unwrap()
            .flatten()
            .unwrap_or_default()
    }
    let setup = [
        "DROP TABLE IF EXISTS t",
        "DROP TABLE IF EXISTS t2",
        "DROP TABLE IF EXISTS log",
        "CREATE TABLE log (m VARCHAR(20))",
        "CREATE TABLE t (id INT PRIMARY KEY, v INT)",
        "CREATE TRIGGER tg1 AFTER INSERT ON t FOR EACH ROW INSERT INTO log VALUES (CONCAT('ins', NEW.id))",
        "CREATE TRIGGER tg2 BEFORE UPDATE ON t FOR EACH ROW SET NEW.v = NEW.v + 100",
    ];

    // DROP TABLE takes the triggers; a new `t` has none, and the names are free.
    for s in setup {
        c.query_drop(s).await.unwrap();
    }
    c.query_drop("DROP TABLE t").await.unwrap();
    assert_eq!(triggers(&mut c).await, "");
    c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, w INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO t VALUES (1, 1)").await.unwrap();
    c.query_drop("UPDATE t SET w = 5").await.unwrap();
    let w: Option<i64> = c.query_first("SELECT w FROM t").await.unwrap();
    assert_eq!(w, Some(5));
    let fired: i64 = c
        .query_first("SELECT COUNT(*) FROM log")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fired, 0);
    c.query_drop("CREATE TRIGGER tg1 AFTER INSERT ON t FOR EACH ROW INSERT INTO log VALUES ('x')")
        .await
        .unwrap();
    assert_eq!(triggers(&mut c).await, "tg1@t");

    // RENAME TABLE and ALTER TABLE ... RENAME move them with the table.
    for rename in ["RENAME TABLE t TO t2", "ALTER TABLE t RENAME TO t2"] {
        for s in setup {
            c.query_drop(s).await.unwrap();
        }
        c.query_drop(rename).await.unwrap();
        assert_eq!(triggers(&mut c).await, "tg1@t2,tg2@t2", "{rename}");
        c.query_drop("INSERT INTO t2 VALUES (1, 1)").await.unwrap();
        c.query_drop("UPDATE t2 SET v = 1").await.unwrap();
        let v: Option<i64> = c.query_first("SELECT v FROM t2").await.unwrap();
        assert_eq!(v, Some(101), "{rename}");
        c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, v INT)")
            .await
            .unwrap();
        c.query_drop("INSERT INTO t VALUES (9, 9)").await.unwrap();
        let log: Vec<String> = c.query("SELECT m FROM log ORDER BY m").await.unwrap();
        assert_eq!(log, vec!["ins1".to_string()], "{rename}");
        c.query_drop("DROP TRIGGER tg1").await.unwrap();
        assert_eq!(triggers(&mut c).await, "tg2@t2", "{rename}");
    }
    c.query_drop("DROP TRIGGER tg2").await.unwrap();
}

/// A subquery in an `UPDATE`'s `SET` was refused with 1235; a scalar subquery
/// with more than one row used the first instead of failing with 1242; and a
/// write that reads its own table in a subquery ran, where MySQL refuses it
/// with 1093 (1443 through a view). Every expectation below is MySQL 8.4's.
#[tokio::test]
async fn subqueries_in_writes_follow_mysql() {
    // (statement, affected rows or error code, t after, o after)
    let cases: &[(&str, Result<u64, u16>, &str, &str)] = &[
        ("UPDATE t SET x=(SELECT MAX(id) FROM o) WHERE id=1", Ok(1), "1:2 2:2 3:3", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT MAX(id) FROM t) WHERE id=1", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT MAX(id) FROM (SELECT id FROM t) d) WHERE id=1", Ok(1), "1:3 2:2 3:3", "1:10 2:20"),
        ("UPDATE t SET x=(WITH c AS (SELECT x FROM t) SELECT MAX(x) FROM c)", Ok(2), "1:3 2:3 3:3", "1:10 2:20"),
        ("UPDATE t SET x=1 WHERE id IN (SELECT id FROM t WHERE x>1)", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t SET x=1 WHERE id IN (SELECT id FROM t AS t2)", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t SET x=1 WHERE id IN (SELECT id FROM (SELECT id FROM t WHERE x>1) d)", Ok(2), "1:1 2:1 3:1", "1:10 2:20"),
        ("UPDATE t SET x=1 WHERE id IN (SELECT id FROM o)", Ok(1), "1:1 2:1 3:3", "1:10 2:20"),
        ("UPDATE t SET x=1 WHERE EXISTS (SELECT 1 FROM t t2 WHERE t2.x > t.x)", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT COUNT(*) FROM o WHERE o.id <= t.id)", Ok(1), "1:1 2:2 3:2", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT v FROM o WHERE o.id=t.id)", Ok(3), "1:10 2:20 3:", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT v FROM o WHERE id=t.id) WHERE EXISTS (SELECT 1 FROM o WHERE o.id=t.id)", Ok(2), "1:10 2:20 3:3", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT id FROM o)", Err(1242), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT v FROM o WHERE o.id=id)", Err(1242), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t SET x = x + (SELECT 1)", Ok(3), "1:2 2:3 3:4", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT MAX(id) FROM ui.t)", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT MAX(id) FROM vo)", Ok(2), "1:2 2:2 3:2", "1:10 2:20"),
        ("UPDATE t SET x=(SELECT MAX(id) FROM v) WHERE id=1", Err(1443), "1:1 2:2 3:3", "1:10 2:20"),
        ("DELETE FROM t WHERE id IN (SELECT id FROM v)", Err(1443), "1:1 2:2 3:3", "1:10 2:20"),
        ("DELETE FROM t WHERE id IN (SELECT id FROM t WHERE x>1)", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("DELETE FROM t WHERE id IN (SELECT id FROM (SELECT id FROM t WHERE x>1) d)", Ok(2), "1:1", "1:10 2:20"),
        ("DELETE FROM t WHERE x > (SELECT AVG(x) FROM t)", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("DELETE FROM t WHERE id IN (SELECT id FROM o)", Ok(2), "3:3", "1:10 2:20"),
        ("DELETE FROM t WHERE x = (SELECT id FROM o)", Err(1242), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t JOIN o ON t.id=o.id SET t.x=(SELECT MAX(x) FROM t)", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t JOIN o ON t.id=o.id SET o.v=(SELECT MAX(x) FROM t)", Ok(2), "1:1 2:2 3:3", "1:3 2:3"),
        ("UPDATE t JOIN o ON t.id=o.id SET t.x=(SELECT MAX(v) FROM o)", Ok(2), "1:20 2:20 3:3", "1:10 2:20"),
        ("UPDATE t JOIN o ON t.id=o.id SET t.x=(SELECT COUNT(*) FROM o o2 WHERE o2.v <= o.v)", Ok(0), "1:1 2:2 3:3", "1:10 2:20"),
        ("UPDATE t JOIN o ON o.id=t.id AND o.id IN (SELECT id FROM t) SET t.x=5", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("DELETE t FROM t JOIN o ON t.id=o.id WHERE t.x IN (SELECT x FROM t)", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("INSERT INTO t SELECT id+10, x FROM t", Ok(3), "1:1 2:2 3:3 11:1 12:2 13:3", "1:10 2:20"),
        ("INSERT INTO t VALUES (20, (SELECT MAX(x) FROM t))", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("INSERT INTO t VALUES (20, (SELECT MAX(v) FROM o))", Ok(1), "1:1 2:2 3:3 20:20", "1:10 2:20"),
        ("INSERT INTO t VALUES (1, 1) ON DUPLICATE KEY UPDATE x=(SELECT MAX(x) FROM t)", Err(1093), "1:1 2:2 3:3", "1:10 2:20"),
        ("INSERT INTO t SELECT 30, (SELECT MAX(x) FROM t)", Ok(1), "1:1 2:2 3:3 30:3", "1:10 2:20"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    let rows =
        "SELECT GROUP_CONCAT(CONCAT_WS(':', id, IFNULL(x, '')) ORDER BY id SEPARATOR ' ') FROM t";
    let orows = "SELECT GROUP_CONCAT(CONCAT_WS(':', id, v) ORDER BY id SEPARATOR ' ') FROM o";
    for (sql, want, want_t, want_o) in cases {
        for s in [
            "DROP VIEW IF EXISTS v",
            "DROP VIEW IF EXISTS vo",
            "DROP TABLE IF EXISTS t",
            "DROP TABLE IF EXISTS o",
            "CREATE TABLE t (id INT PRIMARY KEY, x INT)",
            "INSERT INTO t VALUES (1,1),(2,2),(3,3)",
            "CREATE TABLE o (id INT PRIMARY KEY, v INT)",
            "INSERT INTO o VALUES (1,10),(2,20)",
            "CREATE VIEW v AS SELECT id FROM t",
            "CREATE VIEW vo AS SELECT id FROM o",
        ] {
            c.query_drop(s).await.unwrap();
        }
        let got = match c.query_drop(*sql).await {
            Ok(()) => Ok(c.affected_rows()),
            Err(mysql_async::Error::Server(e)) => Err(e.code),
            Err(e) => panic!("{sql}: {e}"),
        };
        assert_eq!(got, *want, "{sql}");
        let t: Option<String> = c.query_first(rows).await.unwrap().flatten();
        assert_eq!(t.unwrap_or_default(), *want_t, "{sql}");
        let o: Option<String> = c.query_first(orows).await.unwrap().flatten();
        assert_eq!(o.unwrap_or_default(), *want_o, "{sql}");
    }

    // A scalar subquery reads one row or none; more is 1242, wherever it is.
    for sql in [
        "SELECT (SELECT id FROM o)",
        "SELECT id FROM t WHERE x = (SELECT id FROM o)",
    ] {
        match c.query_drop(sql).await {
            Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1242, "{sql}"),
            other => panic!("{sql}: expected 1242, got {other:?}"),
        }
    }
    let none: Option<Option<i64>> = c
        .query_first("SELECT (SELECT id FROM o WHERE id > 5)")
        .await
        .unwrap();
    assert_eq!(none, Some(None));
}

/// A subquery in a `JOIN ... ON` condition was refused with 1235, in SELECT,
/// multi-table UPDATE and DELETE alike. An uncorrelated one is now resolved
/// once; one that reads the joined row -- including the per-group maximum of a
/// `LEFT JOIN` -- is evaluated per joined row, and an outer join still adds
/// the rows left without a match. Every expectation below is MySQL 8.4's.
#[tokio::test]
async fn subqueries_in_join_on_follow_mysql() {
    // (statement, rows as `col:col` separated by spaces, `-` for NULL; an
    // error code as `E<code>`; or for a write `ok<affected>|a after|b after`)
    let cases: &[(&str, &str)] = &[
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id AND b.y=(SELECT MIN(y) FROM c) ORDER BY 1,2", "1:10 2:12"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id AND b.y IN (SELECT y FROM c) ORDER BY 1,2", "1:10 2:12 3:13"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id AND b.y NOT IN (SELECT y FROM c) ORDER BY 1,2", "1:11"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id AND EXISTS (SELECT 1 FROM c WHERE c.y=b.y) ORDER BY 1,2", "1:10 2:12 3:13"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id AND NOT EXISTS (SELECT 1 FROM c WHERE c.y=b.y) ORDER BY 1,2", "1:11"),
        ("SELECT a.id, b.id FROM a LEFT JOIN b ON b.a_id=a.id AND b.y IN (SELECT y FROM c) ORDER BY 1,2", "1:10 2:12 3:13 4:-"),
        ("SELECT a.id, b.id FROM a LEFT JOIN b ON b.a_id=a.id AND b.y=(SELECT MAX(y) FROM b b2 WHERE b2.a_id=a.id) ORDER BY 1,2", "1:11 2:12 3:13 4:-"),
        ("SELECT a.id, b.id FROM a RIGHT JOIN b ON b.a_id=a.id AND a.x < (SELECT COUNT(*) FROM c) ORDER BY 2,1", "1:10 1:11 -:12 -:13 -:14"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=(SELECT MIN(id) FROM a) ORDER BY 1,2", "1:10 1:11 2:10 2:11 3:10 3:11 4:10 4:11"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id JOIN c ON c.y=b.y AND c.id IN (SELECT id FROM c WHERE y>5) ORDER BY 1,2", "3:13"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id AND b.y=(SELECT y FROM c) ORDER BY 1,2", "E1242"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id AND b.y > (SELECT AVG(y) FROM b b2 WHERE b2.a_id=b.a_id) ORDER BY 1,2", "1:11"),
        ("SELECT a.id, COUNT(b.id) FROM a LEFT JOIN b ON b.a_id=a.id AND b.y IN (SELECT y FROM c) GROUP BY a.id ORDER BY 1", "1:1 2:1 3:1 4:0"),
        ("SELECT a.id FROM a WHERE a.id IN (SELECT b.a_id FROM b JOIN c ON c.y=b.y AND c.id=(SELECT MIN(id) FROM c))", "1 2"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id AND b.y IN (SELECT y FROM c WHERE c.id=a.id) ORDER BY 1,2", "1:10"),
        ("SELECT a.id, b.id FROM a, b WHERE b.a_id=a.id AND b.y IN (SELECT y FROM c) ORDER BY 1,2", "1:10 2:12 3:13"),
        ("UPDATE a JOIN b ON b.a_id=a.id AND b.y IN (SELECT y FROM c) SET a.x=a.x+100", "ok3|1:101,2:102,3:103,4:-|10,11,12,13,14"),
        ("DELETE b FROM b JOIN a ON b.a_id=a.id AND a.x=(SELECT MAX(x) FROM a a2)", "ok1|1:1,2:2,3:3,4:-|10,11,12,14"),
        ("DELETE b FROM a JOIN b ON b.a_id=a.id AND b.y IN (SELECT y FROM c)", "ok3|1:1,2:2,3:3,4:-|11,14"),
        ("SELECT a.id, (SELECT COUNT(*) FROM b JOIN c ON c.y=b.y AND b.a_id=a.id) FROM a ORDER BY 1", "1:1 2:1 3:1 4:0"),
        ("SELECT a.id, b.id FROM a RIGHT JOIN b ON b.a_id=a.id AND EXISTS (SELECT 1 FROM c WHERE c.y=b.y) ORDER BY 2,1", "1:10 -:11 2:12 3:13 -:14"),
        ("SELECT a.id, b.id FROM a JOIN b ON b.a_id=a.id AND b.y IN (SELECT y FROM c) ORDER BY b.id DESC LIMIT 2", "3:13 2:12"),
        ("SELECT a.id, COUNT(*) FROM a JOIN b ON b.a_id=a.id AND EXISTS (SELECT 1 FROM c WHERE c.y=b.y) GROUP BY a.id ORDER BY 1", "1:1 2:1 3:1"),
        ("SELECT a.id, b.id FROM a JOIN vb b ON b.a_id=a.id AND b.y=(SELECT MIN(y) FROM c) ORDER BY 1,2", "1:10 2:12"),
        ("SELECT a.id, b.id FROM a LEFT JOIN b ON b.a_id=a.id AND b.y=(SELECT y FROM c WHERE c.y>=b.y) ORDER BY 1,2", "E1242"),
        ("SELECT a.id, b.id FROM a LEFT JOIN b ON b.a_id=a.id AND b.y=(SELECT c.y FROM c WHERE c.id=a.id) WHERE a.x IS NOT NULL ORDER BY 1,2", "1:10 2:- 3:-"),
        ("SELECT DISTINCT a.id FROM a JOIN b ON b.a_id=a.id AND b.y NOT IN (SELECT y FROM c) ORDER BY 1", "1"),
        ("SELECT a.id, b.id, c.id FROM a JOIN b ON b.a_id=a.id LEFT JOIN c ON c.y=b.y AND c.id=(SELECT MAX(c2.id) FROM c c2 WHERE c2.y<=b.y) ORDER BY 1,2", "1:10:1 1:11:- 2:12:1 3:13:2"),
        ("SELECT a.id FROM a LEFT JOIN b ON b.a_id=a.id AND b.y IN (SELECT y FROM c) WHERE b.id IS NULL ORDER BY 1", "4"),
        ("SELECT * FROM a JOIN b USING (id) WHERE b.y IN (SELECT y FROM c)", ""),
        ("SELECT a.id, b.id FROM a LEFT JOIN b ON b.a_id=a.id AND (b.y IN (SELECT y FROM c) OR a.x=3) ORDER BY 1,2", "1:10 2:12 3:13 4:-"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for s in [
        "CREATE TABLE a (id INT PRIMARY KEY, x INT)",
        "INSERT INTO a VALUES (1,1),(2,2),(3,3),(4,NULL)",
        "CREATE TABLE b (id INT PRIMARY KEY, a_id INT, y INT, KEY (a_id))",
        "INSERT INTO b VALUES (10,1,5),(11,1,7),(12,2,5),(13,3,9),(14,NULL,1)",
        "CREATE TABLE c (id INT PRIMARY KEY, y INT)",
        "INSERT INTO c VALUES (1,5),(2,9)",
        "CREATE VIEW vb AS SELECT * FROM b WHERE y > 4",
    ] {
        c.query_drop(s).await.unwrap();
    }
    for (sql, want) in cases {
        let write = sql.starts_with("UPDATE") || sql.starts_with("DELETE");
        if write {
            c.query_drop("BEGIN").await.unwrap();
        }
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
            Err(e) => panic!("{sql}: {e}"),
            Ok(_) if write => {
                let affected = c.affected_rows();
                let a: Option<String> = c
                    .query_first(
                        "SELECT GROUP_CONCAT(CONCAT_WS(':', id, IFNULL(x, '-')) ORDER BY id) FROM a",
                    )
                    .await
                    .unwrap()
                    .flatten();
                let b: Option<String> = c
                    .query_first("SELECT GROUP_CONCAT(id ORDER BY id) FROM b")
                    .await
                    .unwrap()
                    .flatten();
                format!(
                    "ok{affected}|{}|{}",
                    a.unwrap_or_default(),
                    b.unwrap_or_default()
                )
            }
            Ok(rows) => rows
                .iter()
                .map(|row| {
                    (0..row.len())
                        .map(|i| {
                            row.get::<Option<String>, _>(i)
                                .flatten()
                                .unwrap_or_else(|| "-".into())
                        })
                        .collect::<Vec<_>>()
                        .join(":")
                })
                .collect::<Vec<_>>()
                .join(" "),
        };
        if write {
            c.query_drop("ROLLBACK").await.unwrap();
        }
        assert_eq!(got, *want, "{sql}");
    }
}

/// A join in parentheses on the right of another join -- `a LEFT JOIN (b JOIN
/// c ON ...) ON ...`, which mysqldump writes for views and MySQL keeps when
/// an outer join makes the nesting matter -- failed with 1054, because the
/// tables inside the parentheses were never brought into scope. Every
/// expectation below is MySQL 8.4's.
#[tokio::test]
async fn joins_in_parentheses_follow_mysql() {
    // (statement, rows as `col:col` separated by spaces, `-` for NULL; an
    // error code as `E<code>`; or for a write `ok<affected>|a|b|c after`)
    let cases: &[(&str, &str)] = &[
        ("SELECT a.id, b.id, c.id FROM a LEFT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id ORDER BY 1,2,3", "1:10:1 2:12:1 3:13:2 4:-:-"),
        ("SELECT a.id, b.id, c.id FROM a JOIN (b LEFT JOIN c ON c.y=b.y) ON b.a_id=a.id ORDER BY 1,2,3", "1:10:1 1:11:- 2:12:1 3:13:2"),
        ("SELECT a.id, b.id, c.id FROM a LEFT JOIN (b LEFT JOIN c ON c.y=b.y) ON b.a_id=a.id ORDER BY 1,2,3", "1:10:1 1:11:- 2:12:1 3:13:2 4:-:-"),
        ("SELECT a.id, b.id, c.id FROM a RIGHT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id ORDER BY 2,3,1", "1:10:1 2:12:1 3:13:2"),
        ("SELECT a.id, b.id, c.id, d.id FROM a LEFT JOIN (b JOIN (c LEFT JOIN d ON d.c_id=c.id) ON c.y=b.y) ON b.a_id=a.id ORDER BY 1,2,3,4", "1:10:1:100 2:12:1:100 3:13:2:- 4:-:-:-"),
        ("SELECT a.id, bb.id, cc.id FROM a LEFT JOIN (b AS bb JOIN c AS cc ON cc.y=bb.y) ON bb.a_id=a.id ORDER BY 1,2,3", "1:10:1 2:12:1 3:13:2 4:-:-"),
        ("SELECT * FROM a LEFT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id ORDER BY a.id, b.id", "1:1:10:1:5:1:5 2:2:12:2:5:1:5 3:3:13:3:9:2:9 4:-:-:-:-:-:-"),
        ("SELECT b.*, a.id FROM a LEFT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id ORDER BY a.id, b.id", "10:1:5:1 12:2:5:2 13:3:9:3 -:-:-:4"),
        ("SELECT a.id, COUNT(c.id) FROM a LEFT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id GROUP BY a.id ORDER BY 1", "1:1 2:1 3:1 4:0"),
        ("SELECT a.id, c.id FROM a LEFT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id ORDER BY c.id DESC, a.id LIMIT 2", "3:2 1:1"),
        ("SELECT a.id, c.id FROM a LEFT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id WHERE c.id IS NULL ORDER BY 1", "4:-"),
        ("SELECT a.id, c.id FROM a LEFT JOIN (b JOIN c USING (y)) ON b.a_id=a.id ORDER BY 1,2", "1:1 2:1 3:2 4:-"),
        ("SELECT a.id, b.id FROM a LEFT JOIN (b JOIN c ON c.y=b.y AND c.id > 1) ON b.a_id=a.id AND a.x > 1 ORDER BY 1,2", "1:- 2:- 3:13 4:-"),
        ("SELECT a.id, b.id, d.id FROM a, (b LEFT JOIN c ON c.y=b.y) LEFT JOIN d ON d.c_id=c.id WHERE b.a_id=a.id ORDER BY 1,2,3", "1:10:100 1:11:- 2:12:100 3:13:-"),
        ("SELECT * FROM vn ORDER BY aid, bid, cid", "1:10:1 2:12:1 3:13:2 4:-:-"),
        ("SELECT a.id FROM a WHERE EXISTS (SELECT 1 FROM b LEFT JOIN (c JOIN d ON d.c_id=c.id) ON c.y=b.y WHERE b.a_id=a.id AND d.id IS NOT NULL) ORDER BY 1", "1 2"),
        ("SELECT a.id, b.id FROM a LEFT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id AND c.id=(SELECT MIN(id) FROM c) ORDER BY 1,2", "1:10 2:12 3:- 4:-"),
        ("UPDATE a LEFT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id SET a.x = IFNULL(c.id, -1)", "ok3|1:1,2:1,3:2,4:-1|10:1,11:1,12:2,13:3,14:-|1,2,3"),
        ("DELETE b FROM a JOIN (b LEFT JOIN c ON c.y=b.y) ON b.a_id=a.id WHERE c.id IS NULL", "ok1|1:1,2:2,3:3,4:-|10:1,12:2,13:3,14:-|1,2,3"),
        ("UPDATE a JOIN (b LEFT JOIN c ON c.y=b.y) ON b.a_id=a.id SET b.a_id = NULL WHERE c.id IS NULL", "ok1|1:1,2:2,3:3,4:-|10:1,11:-,12:2,13:3,14:-|1,2,3"),
        ("DELETE b, c FROM a JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id WHERE a.id=3", "ok2|1:1,2:2,3:3,4:-|10:1,11:1,12:2,14:-|1,3"),
        ("SELECT a.id, bb.id FROM a LEFT JOIN (b AS bb JOIN c ON c.y=bb.y) ON bb.a_id=a.id WHERE b.id = 1", "E1054"),
        ("SELECT a.id FROM a LEFT JOIN (b JOIN b ON 1=1) ON 1=1", "E1066"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for s in [
        "CREATE TABLE a (id INT PRIMARY KEY, x INT)",
        "INSERT INTO a VALUES (1,1),(2,2),(3,3),(4,NULL)",
        "CREATE TABLE b (id INT PRIMARY KEY, a_id INT, y INT)",
        "INSERT INTO b VALUES (10,1,5),(11,1,7),(12,2,5),(13,3,9),(14,NULL,1)",
        "CREATE TABLE c (id INT PRIMARY KEY, y INT)",
        "INSERT INTO c VALUES (1,5),(2,9),(3,8)",
        "CREATE TABLE d (id INT PRIMARY KEY, c_id INT, z INT)",
        "INSERT INTO d VALUES (100,1,0),(101,3,1)",
        "CREATE VIEW vn AS SELECT a.id AS aid, b.id AS bid, c.id AS cid \
         FROM a LEFT JOIN (b JOIN c ON c.y=b.y) ON b.a_id=a.id",
    ] {
        c.query_drop(s).await.unwrap();
    }
    for (sql, want) in cases {
        let write = sql.starts_with("UPDATE") || sql.starts_with("DELETE");
        if write {
            c.query_drop("BEGIN").await.unwrap();
        }
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
            Err(e) => panic!("{sql}: {e}"),
            Ok(_) if write => {
                let affected = c.affected_rows();
                let mut state = Vec::new();
                for check in [
                    "SELECT GROUP_CONCAT(CONCAT_WS(':', id, IFNULL(x, '-')) ORDER BY id) FROM a",
                    "SELECT GROUP_CONCAT(CONCAT_WS(':', id, IFNULL(a_id, '-')) ORDER BY id) FROM b",
                    "SELECT GROUP_CONCAT(id ORDER BY id) FROM c",
                ] {
                    let v: Option<String> = c.query_first(check).await.unwrap().flatten();
                    state.push(v.unwrap_or_default());
                }
                format!("ok{affected}|{}", state.join("|"))
            }
            Ok(rows) => rows
                .iter()
                .map(|row| {
                    (0..row.len())
                        .map(|i| {
                            row.get::<Option<String>, _>(i)
                                .flatten()
                                .unwrap_or_else(|| "-".into())
                        })
                        .collect::<Vec<_>>()
                        .join(":")
                })
                .collect::<Vec<_>>()
                .join(" "),
        };
        if write {
            c.query_drop("ROLLBACK").await.unwrap();
        }
        assert_eq!(got, *want, "{sql}");
    }
}

/// A BIGINT column without an index compared as `f64` on the aggregation
/// path, so above 2^53 a value matched its neighbours: `COUNT(*) ... WHERE
/// cust = 9007199254740993` counted the 9007199254740992 rows too. An integer
/// against a DECIMAL also went through `f64`, and an integer column against a
/// string or float constant did not take MySQL's exact integer comparison.
/// Every expectation below is MySQL 8.4's.
#[tokio::test]
async fn bigint_comparisons_are_exact_above_two_to_the_fifty_third() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE bl (id INT PRIMARY KEY, cust BIGINT, name VARCHAR(20))")
        .await
        .unwrap();
    for start in (0..20_000).step_by(5_000) {
        let values = (start..start + 5_000)
            .map(|j: i64| format!("({j},{},'n{j}')", 9_007_199_254_740_992 + j % 4))
            .collect::<Vec<_>>()
            .join(",");
        c.query_drop(format!("INSERT INTO bl VALUES {values}"))
            .await
            .unwrap();
    }
    for s in [
        "CREATE TABLE bt (id INT PRIMARY KEY, cust BIGINT, s VARCHAR(30), \
         d DECIMAL(30,2), f DOUBLE, u BIGINT UNSIGNED)",
        "INSERT INTO bt VALUES \
         (1,9007199254740993,'9007199254740992',9007199254740992.00,9007199254740992,18446744073709551614), \
         (2,9007199254740993,'9007199254740993',9007199254740993.00,9007199254740994,18446744073709551615)",
    ] {
        c.query_drop(s).await.unwrap();
    }

    let cases: &[(&str, &str)] = &[
        (
            "SELECT COUNT(*) FROM bl WHERE cust = 9007199254740993",
            "5000",
        ),
        (
            "SELECT COUNT(*) FROM bl WHERE cust > 9007199254740993",
            "10000",
        ),
        (
            "SELECT COUNT(*) FROM bl WHERE cust >= 9007199254740993",
            "15000",
        ),
        (
            "SELECT COUNT(*) FROM bl WHERE cust <> 9007199254740993",
            "15000",
        ),
        (
            "SELECT COUNT(*) FROM bl WHERE cust IN (9007199254740993)",
            "5000",
        ),
        (
            "SELECT COUNT(*) FROM bl WHERE cust BETWEEN 9007199254740993 AND 9007199254740994",
            "10000",
        ),
        (
            "SELECT SUM(id) FROM bl WHERE cust = 9007199254740993",
            "49995000",
        ),
        (
            "SELECT COUNT(*) FROM bl WHERE cust = 9007199254740993 AND name LIKE 'n1%'",
            "2778",
        ),
        ("SELECT COUNT(DISTINCT cust) FROM bl", "4"),
        // An integer column against a constant that converts without loss
        // compares as integers; anything else follows the general rule.
        ("SELECT id FROM bt WHERE cust = '9007199254740992'", ""),
        ("SELECT id FROM bt WHERE cust = '9007199254740992.0'", ""),
        ("SELECT id FROM bt WHERE '9007199254740992' = cust", ""),
        ("SELECT id FROM bt WHERE cust <=> '9007199254740992'", ""),
        ("SELECT id FROM bt WHERE cust = 9007199254740992e0", ""),
        ("SELECT id FROM bt WHERE cust IN ('9007199254740992')", ""),
        (
            "SELECT id FROM bt WHERE cust BETWEEN '9007199254740992' AND '9007199254740992'",
            "",
        ),
        (
            "SELECT COUNT(*) FROM bt WHERE cust = '9007199254740992'",
            "0",
        ),
        ("SELECT id FROM bt WHERE u = '18446744073709551614'", "1"),
        (
            "SELECT id FROM bt WHERE cust = ' 9007199254740993' ORDER BY id",
            "1 2",
        ),
        (
            "SELECT id FROM bt WHERE cust = '9007199254740993abc' ORDER BY id",
            "1 2",
        ),
        (
            "SELECT id FROM bt WHERE cust = '9007199254740992.5' ORDER BY id",
            "1 2",
        ),
        ("SELECT id FROM bt WHERE cust = s ORDER BY id", "1 2"),
        (
            "SELECT id FROM bt WHERE s = 9007199254740993 ORDER BY id",
            "1 2",
        ),
        ("SELECT id FROM bt WHERE cust = f", "1"),
        ("SELECT 9007199254740993 = '9007199254740992'", "1"),
        // An integer against a DECIMAL compares as decimals, exactly.
        ("SELECT id FROM bt WHERE cust = d", "2"),
        ("SELECT id FROM bt WHERE cust = 9007199254740993.00", "1 2"),
        ("SELECT id FROM bt WHERE cust = 9007199254740992.50", ""),
        ("SELECT 9007199254740993 = 9007199254740992.0", "0"),
    ];
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got = rows
            .iter()
            .map(|row| row.get::<String, _>(0).unwrap_or_default())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(got, *want, "{sql}");
    }
}

/// ALTER TABLE accepted changes that existing rows broke -- NOT NULL over
/// NULLs, TINYINT over 300, a UNIQUE key over duplicates, a foreign key over
/// orphans, an ENUM over non-members -- and left those rows in place while the
/// new rule refused only later writes. Each is now refused with MySQL's error,
/// and the table is left as it was. Every expectation below is MySQL 8.4's.
#[tokio::test]
async fn alter_table_refuses_changes_existing_rows_break() {
    // (ALTER, its outcome, a later write, its outcome); `ok<n>` or `E<code>`.
    let cases: &[(&str, &str, &str, &str)] = &[
        (
            "ALTER TABLE ac MODIFY n INT NOT NULL",
            "E1138",
            "INSERT INTO ac (id,n) VALUES (9,NULL)",
            "ok1",
        ),
        (
            "ALTER TABLE ac MODIFY v TINYINT",
            "E1264",
            "INSERT INTO ac (id,v) VALUES (9,300)",
            "ok1",
        ),
        (
            "ALTER TABLE ac MODIFY v INT UNSIGNED",
            "E1264",
            "INSERT INTO ac (id,v) VALUES (9,-5)",
            "ok1",
        ),
        (
            "ALTER TABLE ac MODIFY s VARCHAR(3)",
            "E1265",
            "INSERT INTO ac (id,s) VALUES (9,'abcd')",
            "ok1",
        ),
        (
            "ALTER TABLE ac MODIFY e ENUM('a','b')",
            "E1265",
            "INSERT INTO ac (id,e) VALUES (9,'zz')",
            "ok1",
        ),
        (
            "ALTER TABLE ac MODIFY dt DATE",
            "E1292",
            "INSERT INTO ac (id,dt) VALUES (9,'bad')",
            "ok1",
        ),
        (
            "ALTER TABLE ac CHANGE n n2 INT NOT NULL",
            "E1138",
            "INSERT INTO ac (id) VALUES (9)",
            "ok1",
        ),
        (
            "ALTER TABLE ac ADD UNIQUE KEY u (id)",
            "E1062",
            "INSERT INTO ac (id) VALUES (1)",
            "ok1",
        ),
        (
            "ALTER TABLE ac ADD PRIMARY KEY (id)",
            "E1062",
            "INSERT INTO ac (id) VALUES (1)",
            "ok1",
        ),
        (
            "ALTER TABLE ac ADD PRIMARY KEY (p)",
            "E1138",
            "INSERT INTO ac (p) VALUES (NULL)",
            "ok1",
        ),
        (
            "ALTER TABLE ac ADD CONSTRAINT ck CHECK (v < 100)",
            "E3819",
            "INSERT INTO ac (id,v) VALUES (9,500)",
            "ok1",
        ),
        (
            "ALTER TABLE ac ADD FOREIGN KEY (p) REFERENCES ap(id)",
            "E1452",
            "INSERT INTO ac (id,p) VALUES (9,77)",
            "ok1",
        ),
        (
            "ALTER TABLE ac ADD COLUMN z INT NOT NULL",
            "ok0",
            "INSERT INTO ac (id) VALUES (9)",
            "E1364",
        ),
        (
            "CREATE UNIQUE INDEX ux ON ac (n)",
            "E1062",
            "INSERT INTO ac (id,n) VALUES (9,5)",
            "ok1",
        ),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    let outcome = |result: std::result::Result<(), mysql_async::Error>, affected: u64| match result
    {
        Ok(()) => format!("ok{affected}"),
        Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
        Err(e) => panic!("{e}"),
    };
    for (alter, want_alter, after, want_after) in cases {
        for s in [
            "DROP TABLE IF EXISTS ac",
            "DROP TABLE IF EXISTS ap",
            "CREATE TABLE ap (id INT PRIMARY KEY)",
            "INSERT INTO ap VALUES (1),(2)",
            "CREATE TABLE ac (id INT, n INT, v INT, s VARCHAR(10), e VARCHAR(10), dt VARCHAR(20), p INT)",
            "INSERT INTO ac VALUES (1,NULL,300,'abcdef','a','2020-01-01',1), \
             (2,5,-1,'xy','zz','not-a-date',9),(2,5,7,'q','b','2021-02-03',NULL)",
        ] {
            c.query_drop(s).await.unwrap();
        }
        let result = c.query_drop(*alter).await;
        let got = outcome(result, c.affected_rows());
        assert_eq!(got, *want_alter, "{alter}");
        let rows: Vec<mysql_async::Row> = c.query("SELECT * FROM ac").await.unwrap();
        assert_eq!(rows.len(), 3, "{alter} must leave the rows in place");
        let result = c.query_drop(*after).await;
        let got = outcome(result, c.affected_rows());
        assert_eq!(got, *want_after, "{alter}, then {after}");
    }

    // A string shortened in its own type is truncated (1265); one converted
    // from another type is too long (1406).
    for (from, to, want) in [
        ("VARCHAR(4)", "VARCHAR(3)", 1265),
        ("CHAR(4)", "CHAR(3)", 1265),
        ("CHAR(4)", "VARCHAR(3)", 1406),
        ("TEXT", "VARCHAR(3)", 1406),
    ] {
        c.query_drop("DROP TABLE IF EXISTS dz").await.unwrap();
        c.query_drop(format!("CREATE TABLE dz (s {from})"))
            .await
            .unwrap();
        c.query_drop("INSERT INTO dz VALUES ('abcd')")
            .await
            .unwrap();
        match c.query_drop(format!("ALTER TABLE dz MODIFY s {to}")).await {
            Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, want, "{from} -> {to}"),
            other => panic!("{from} -> {to}: {other:?}"),
        }
    }

    // A later ENUM really is enforced, and an ALTER that rows satisfy passes.
    c.query_drop("DROP TABLE IF EXISTS en").await.unwrap();
    c.query_drop("CREATE TABLE en (id INT, e VARCHAR(5) NOT NULL DEFAULT 'a', n INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO en VALUES (1,'a',1),(2,'b',2)")
        .await
        .unwrap();
    for ok in [
        "ALTER TABLE en MODIFY e ENUM('a','b') NOT NULL",
        "ALTER TABLE en MODIFY n TINYINT NOT NULL",
        "ALTER TABLE en ADD UNIQUE KEY (id)",
        "ALTER TABLE en ADD CONSTRAINT pos CHECK (n > 0)",
    ] {
        c.query_drop(ok)
            .await
            .unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    for (sql, want) in [
        ("INSERT INTO en VALUES (3,'zz',3)", 1265),
        ("INSERT INTO en VALUES (3,'a',0)", 3819),
        ("INSERT INTO en VALUES (1,'a',3)", 1062),
        ("INSERT INTO en (id) VALUES (3)", 1364),
    ] {
        match c.query_drop(sql).await {
            Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, want, "{sql}"),
            other => panic!("{sql}: {other:?}"),
        }
    }

    // `() VALUES ()` writes a row of defaults.
    c.query_drop("CREATE TABLE dd (id INT PRIMARY KEY AUTO_INCREMENT, b INT DEFAULT 3)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dd () VALUES (), ()")
        .await
        .unwrap();
    c.query_drop("INSERT INTO dd VALUES ()").await.unwrap();
    let rows: Vec<(i64, i64)> = c.query("SELECT id, b FROM dd ORDER BY id").await.unwrap();
    assert_eq!(rows, vec![(1, 3), (2, 3), (3, 3)]);
}

/// sqlparser 0.53 read the right side of `DIV` at the lowest precedence, so
/// `7 DIV 2 + 1` was `7 DIV 3` and `a DIV b = 3` was `a DIV (b = 3)`, and it
/// unwrapped that parse: `SELECT 1 DIV 2 << 1` panicked and, with
/// `panic = "abort"`, ended the server. The binary `MOD` was a syntax error and
/// `XOR` unsupported. Every expectation below is MySQL 8.4's.
#[tokio::test]
async fn div_mod_and_xor_follow_mysql_precedence() {
    // (expression, `SELECT` result; `None` for NULL)
    let cases: &[(&str, &str)] = &[
        ("7 DIV 2 = 3", "1"),
        ("7 DIV 2 + 1", "4"),
        ("1 + 7 DIV 2", "4"),
        ("7 DIV 2 - 1", "2"),
        ("7 DIV 2 * 2", "6"),
        ("2 * 7 DIV 2", "7"),
        ("7 DIV 2 / 2", "1.5000"),
        ("7 DIV 2 % 2", "1"),
        ("7 DIV 2 DIV 2", "1"),
        ("7 DIV (2 + 1)", "2"),
        ("7 DIV 2 < 4", "1"),
        ("7 DIV 2 <> 3", "0"),
        ("7 DIV 2 = 3 AND 1", "1"),
        ("7 DIV 2 = 3 OR 0", "1"),
        ("7 DIV 2 IS NULL", "0"),
        ("7 DIV 2 IS NOT NULL", "1"),
        ("7 DIV 2 BETWEEN 3 AND 4", "1"),
        ("7 DIV 2 IN (3, 9)", "1"),
        ("7 DIV 2 NOT IN (3)", "0"),
        ("7 DIV 2 LIKE '3'", "1"),
        ("7 DIV -2", "-3"),
        ("-7 DIV 2", "-3"),
        ("7 DIV 2 ^ 1", "2"),
        ("7 DIV 2 | 8", "11"),
        ("7 DIV 2 & 2", "2"),
        ("7 DIV 2 << 1", "6"),
        ("NOT 7 DIV 2 = 3", "0"),
        ("7 DIV 2 = 3 XOR 1", "0"),
        ("7 DIV 2 IS TRUE", "1"),
        ("7 DIV 2 <=> 3", "1"),
        ("7 DIV 0 + 1", "None"),
        ("7 MOD 4", "3"),
        ("7 MOD 4 = 3", "1"),
        ("7 MOD 4 + 1", "4"),
        ("1 + 7 MOD 4", "4"),
        ("7 MOD 4 * 2", "6"),
        ("7 MOD 4 DIV 2", "1"),
        ("MOD(7, 4)", "3"),
        ("7 % 4 = 3", "1"),
        ("CASE WHEN 7 DIV 2 = 3 THEN 'y' ELSE 'n' END", "y"),
        ("ABS(7 DIV 2 - 9)", "6"),
        ("(7 DIV 2) + 1", "4"),
        ("1 XOR 0", "1"),
        ("1 XOR 1", "0"),
        ("1 XOR NULL", "None"),
        ("0 XOR 0 XOR 1", "1"),
        ("1 = 1 XOR 1 = 2", "1"),
        ("1 = 1 XOR 1 = 1", "0"),
        ("1 OR 1 XOR 1", "1"),
        ("1 XOR 1 OR 1", "1"),
        ("0 AND 1 XOR 1", "1"),
        ("1 XOR 1 AND 0", "1"),
        ("NOT 1 XOR 1", "1"),
        ("NOT (1 XOR 1)", "1"),
        ("1 XOR NOT 1", "1"),
        ("(1 XOR 1) = 0", "1"),
        ("1 XOR 1 = 0", "1"),
        ("2 XOR 0", "1"),
        ("'a' XOR 0", "0"),
        ("1 OR 0 XOR 1 OR 0", "1"),
        ("0 XOR 1 AND 1 XOR 1", "0"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for (expr, want) in cases {
        let got: Option<Option<String>> = c
            .query_first(format!("SELECT {expr}"))
            .await
            .unwrap_or_else(|e| panic!("{expr}: {e}"));
        let got = got.flatten().unwrap_or_else(|| "None".into());
        assert_eq!(got, *want, "{expr}");
    }

    // What used to end the server is a syntax error, and the server stays up.
    for sql in ["SELECT 1 DIV", "SELECT 1 XOR", "SELECT 1 MOD"] {
        match c.query_drop(sql).await {
            Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1064, "{sql}"),
            other => panic!("{sql}: {other:?}"),
        }
    }
    let shifted: Option<i64> = c.query_first("SELECT 1 DIV 2 << 1").await.unwrap();
    assert_eq!(shifted, Some(0));

    // Over columns, and in SQL that is stored and parsed again: a view, a CHECK
    // constraint, a trigger, and the ORDER BY of an UPDATE.
    for s in [
        "CREATE TABLE sd (id INT PRIMARY KEY, a INT, b INT, c INT, CHECK (a DIV 2 + 1 > 1))",
        "CREATE TABLE sl (m INT)",
        "CREATE VIEW vd AS SELECT id, a DIV b + 1 AS q, a = 1 XOR b = 1 AS x FROM sd",
        "CREATE TRIGGER td AFTER INSERT ON sd FOR EACH ROW INSERT INTO sl VALUES (NEW.a DIV 2 + 1)",
        "INSERT INTO sd VALUES (1,7,2,0)",
        "INSERT INTO sd VALUES (3,9,3,0)",
    ] {
        c.query_drop(s).await.unwrap_or_else(|e| panic!("{s}: {e}"));
    }
    match c.query_drop("INSERT INTO sd VALUES (2,1,1,0)").await {
        Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 3819),
        other => panic!("CHECK (a DIV 2 + 1 > 1): {other:?}"),
    }
    let view: Vec<(i64, i64, i64)> = c.query("SELECT * FROM vd ORDER BY id").await.unwrap();
    assert_eq!(view, vec![(1, 4, 0), (3, 4, 0)]);
    let logged: Vec<i64> = c.query("SELECT m FROM sl ORDER BY m").await.unwrap();
    assert_eq!(logged, vec![4, 5]);
    c.query_drop("UPDATE sd SET c = 1 ORDER BY a DIV b + 1 DESC LIMIT 1")
        .await
        .unwrap();
    let updated: Vec<(i64, i64)> = c.query("SELECT id, c FROM sd ORDER BY id").await.unwrap();
    assert_eq!(updated, vec![(1, 1), (3, 0)]);
    let rows: Vec<(i64, i64)> = c
        .query("SELECT id, a DIV b + 1 FROM sd WHERE a DIV b = 3 XOR c = 1 ORDER BY id")
        .await
        .unwrap();
    assert_eq!(rows, vec![(3, 4)]);
}

/// MySQL index definitions sqlparser 0.53 rejected with 1064 -- `USING BTREE`
/// after the key parts (every Navicat and `SHOW CREATE TABLE` index), `ASC` /
/// `DESC` key parts, `COMMENT` / `VISIBLE` / `KEY_BLOCK_SIZE` options, and
/// `ALGORITHM` / `LOCK` -- so a Navicat dump could not be restored. All are
/// accepted by MySQL 8.4 and here. A foreign key also shares an index that
/// leads with its columns, as in MySQL, instead of adding one of its own.
#[tokio::test]
async fn mysql_index_definitions_are_accepted() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for def in [
        "PRIMARY KEY (id) USING BTREE",
        "PRIMARY KEY USING BTREE (id)",
        "PRIMARY KEY (id ASC)",
        "PRIMARY KEY (id DESC)",
        "PRIMARY KEY (id), KEY k (a) USING BTREE",
        "PRIMARY KEY (id), KEY k (a) USING HASH",
        "PRIMARY KEY (id), KEY k USING BTREE (a)",
        "PRIMARY KEY (id), KEY k (a DESC, b ASC) USING BTREE",
        "PRIMARY KEY (id), UNIQUE KEY u (a DESC)",
        "PRIMARY KEY (id), UNIQUE INDEX u (a, c) USING BTREE",
        "PRIMARY KEY (id), INDEX k (b(10) DESC) USING BTREE",
        "PRIMARY KEY (id), KEY k (a) USING BTREE COMMENT 'x'",
        "PRIMARY KEY (id), KEY k (a) INVISIBLE",
        "PRIMARY KEY (id), KEY k (a) KEY_BLOCK_SIZE=8",
        "PRIMARY KEY (id), CONSTRAINT u2 UNIQUE (a) USING BTREE",
        "PRIMARY KEY (id) COMMENT 'pk'",
    ] {
        c.query_drop("DROP TABLE IF EXISTS ix").await.unwrap();
        c.query_drop(format!(
            "CREATE TABLE ix (id INT NOT NULL, a INT, b VARCHAR(40), c INT, {def})"
        ))
        .await
        .unwrap_or_else(|e| panic!("{def}: {e}"));
    }
    c.query_drop("DROP TABLE IF EXISTS ix").await.unwrap();
    c.query_drop("CREATE TABLE ix (id INT PRIMARY KEY, a INT, b VARCHAR(40), c INT)")
        .await
        .unwrap();
    for sql in [
        "CREATE INDEX i1 ON ix (a) USING BTREE",
        "CREATE INDEX i2 USING BTREE ON ix (a)",
        "CREATE UNIQUE INDEX i4 ON ix (c ASC) USING BTREE",
        "CREATE INDEX i5 ON ix (b(10) DESC)",
        "ALTER TABLE ix ADD INDEX i6 (a) USING BTREE",
        "ALTER TABLE ix ADD INDEX i7 (a DESC, c)",
        "ALTER TABLE ix ADD KEY i9 USING BTREE (c)",
        "ALTER TABLE ix ADD INDEX i10 (a) COMMENT 'x' INVISIBLE",
        "CREATE INDEX i11 ON ix (a) ALGORITHM=INPLACE LOCK=NONE",
        "ALTER TABLE ix ADD COLUMN d INT, ALGORITHM=INPLACE, LOCK=NONE",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    // A unique index normalised this way still enforces uniqueness.
    c.query_drop("INSERT INTO ix (id, c) VALUES (1, 5)")
        .await
        .unwrap();
    match c.query_drop("INSERT INTO ix (id, c) VALUES (2, 5)").await {
        Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1062),
        other => panic!("UNIQUE (c ASC) USING BTREE: {other:?}"),
    }

    // A Navicat dump's table: the foreign key shares the composite index that
    // leads with its column, as in MySQL, and still cascades and restricts.
    for s in [
        "SET FOREIGN_KEY_CHECKS = 0",
        "DROP TABLE IF EXISTS `lines`",
        "DROP TABLE IF EXISTS `orders`",
        "CREATE TABLE `orders` (\n  `id` bigint unsigned NOT NULL AUTO_INCREMENT,\n  \
         PRIMARY KEY (`id`) USING BTREE\n) ENGINE=InnoDB AUTO_INCREMENT=3 \
         DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
        "CREATE TABLE `lines` (\n  `id` bigint unsigned NOT NULL AUTO_INCREMENT,\n  \
         `order_id` bigint unsigned NOT NULL,\n  `pos` int NOT NULL,\n  \
         PRIMARY KEY (`id`) USING BTREE,\n  \
         UNIQUE KEY `lines_order_pos` (`order_id`,`pos`) USING BTREE,\n  \
         CONSTRAINT `lines_order_fk` FOREIGN KEY (`order_id`) REFERENCES `orders` (`id`) \
         ON DELETE CASCADE ON UPDATE RESTRICT\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 \
         COLLATE=utf8mb4_unicode_ci",
        "BEGIN",
        "INSERT INTO `orders` VALUES (1)",
        "INSERT INTO `orders` VALUES (2)",
        "INSERT INTO `lines` VALUES (1, 1, 1)",
        "INSERT INTO `lines` VALUES (2, 1, 2)",
        "INSERT INTO `lines` VALUES (3, 2, 1)",
        "COMMIT",
        "SET FOREIGN_KEY_CHECKS = 1",
    ] {
        c.query_drop(s).await.unwrap_or_else(|e| panic!("{s}: {e}"));
    }
    let indexes: Vec<String> = c
        .query(
            "SELECT DISTINCT INDEX_NAME FROM information_schema.STATISTICS \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'lines' ORDER BY INDEX_NAME",
        )
        .await
        .unwrap();
    assert_eq!(indexes, vec!["lines_order_pos", "PRIMARY"]);
    match c
        .query_drop("UPDATE `orders` SET id = 9 WHERE id = 1")
        .await
    {
        Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1451),
        other => panic!("ON UPDATE RESTRICT: {other:?}"),
    }
    c.query_drop("DELETE FROM `orders` WHERE id = 1")
        .await
        .unwrap();
    let left: Vec<i64> = c.query("SELECT id FROM `lines` ORDER BY id").await.unwrap();
    assert_eq!(left, vec![3]);
}

#[tokio::test]
async fn having_without_group_by_follows_mysql() {
    // (query, rows as `a,b;c,d`, NULL as `NULL`; `E<code>` for an error),
    // measured on MySQL 8.4.
    let cases: &[(&str, &str)] = &[
        ("SELECT COUNT(*) FROM t HAVING COUNT(*) > 3", "4"),
        ("SELECT COUNT(*) FROM t HAVING COUNT(*) > 4", ""),
        ("SELECT COUNT(*) AS n FROM t HAVING n > 3", "4"),
        ("SELECT COUNT(*) AS n FROM t HAVING n > 4", ""),
        ("SELECT SUM(a) FROM t HAVING SUM(a) = 70", "70"),
        ("SELECT SUM(a) FROM t HAVING SUM(a) < 70", ""),
        ("SELECT SUM(a) FROM t HAVING MAX(a) > 30", "70"),
        ("SELECT SUM(a) FROM t HAVING MAX(a) > 50", ""),
        ("SELECT MIN(a), MAX(a) FROM t HAVING MIN(a) = 10 AND MAX(a) = 40", "10,40"),
        ("SELECT 1 FROM t HAVING COUNT(*) > 0", "1"),
        ("SELECT 1 FROM t HAVING COUNT(*) > 10", ""),
        ("SELECT COUNT(*) FROM e HAVING COUNT(*) > 0", ""),
        ("SELECT COUNT(*) FROM e HAVING COUNT(*) = 0", "0"),
        ("SELECT SUM(a) FROM e HAVING SUM(a) IS NULL", "NULL"),
        ("SELECT COUNT(*) FROM t WHERE a > 15 HAVING COUNT(*) = 2", "2"),
        ("SELECT COUNT(*) FROM t WHERE a > 15 HAVING COUNT(*) = 3", ""),
        ("SELECT COUNT(*) FROM t HAVING 1", "4"),
        ("SELECT COUNT(*) FROM t HAVING 0", ""),
        ("SELECT COUNT(*) FROM t HAVING NULL", ""),
        ("SELECT id FROM t HAVING id > 2 ORDER BY id", "3;4"),
        ("SELECT id, a FROM t HAVING a > 15 ORDER BY id", "2,20;4,40"),
        ("SELECT id AS x FROM t HAVING x > 2 ORDER BY id", "3;4"),
        ("SELECT a FROM t HAVING a IS NULL", "NULL"),
        ("SELECT id FROM t HAVING 0", ""),
        ("SELECT id FROM t HAVING 1 ORDER BY id", "1;2;3;4"),
        ("SELECT a*2 AS d FROM t HAVING d > 30 ORDER BY d", "40;80"),
        ("SELECT id FROM t HAVING a > 15 ORDER BY id", "E1054"),
        ("SELECT id FROM t WHERE b = 'x' HAVING id > 1", "3"),
        ("SELECT COUNT(*) FROM t HAVING id > 0", "E1054"),
        ("SELECT COUNT(DISTINCT b) FROM t HAVING COUNT(DISTINCT b) = 2", "2"),
        ("SELECT AVG(a) FROM t HAVING AVG(a) > 20", "23.3333"),
        ("SELECT COUNT(*) c FROM t HAVING c > 3 ORDER BY c LIMIT 1", "4"),
        ("SELECT COUNT(*) c FROM t HAVING c > 3 LIMIT 0", ""),
        ("SELECT COUNT(*) FROM t HAVING COUNT(*) > (SELECT COUNT(*) FROM e)", "4"),
        ("SELECT COUNT(*) FROM t HAVING COUNT(*) > (SELECT 10)", ""),
        ("SELECT * FROM (SELECT COUNT(*) n FROM t HAVING n > 10) d", ""),
        ("SELECT * FROM (SELECT COUNT(*) n FROM t HAVING n > 1) d", "4"),
        ("SELECT (SELECT COUNT(*) FROM t HAVING COUNT(*) > 10)", "NULL"),
        ("SELECT EXISTS (SELECT COUNT(*) FROM t HAVING COUNT(*) > 10)", "0"),
        ("SELECT COUNT(*) FROM t HAVING COUNT(*) > 3 UNION ALL SELECT 99", "4;99"),
        ("SELECT COUNT(*) FROM t HAVING COUNT(*) > 4 UNION ALL SELECT 99", "99"),
        ("SELECT DISTINCT b FROM t HAVING b = 'x'", "x"),
        ("SELECT t.id, t2.id FROM t JOIN t t2 ON t.id = t2.id HAVING COUNT(*) > 10 E1140", "E1064"),
        ("SELECT COUNT(*) FROM t JOIN t t2 ON t.id = t2.id HAVING COUNT(*) = 4", "4"),
        ("SELECT COUNT(*) FROM t JOIN t t2 ON t.id = t2.id HAVING COUNT(*) > 4", ""),
        ("SELECT GROUP_CONCAT(id ORDER BY id) FROM t HAVING COUNT(*) > 10", ""),
        ("SELECT COUNT(*) FROM t HAVING SUM(a) > 100", ""),
        ("SELECT COUNT(*) FROM t HAVING COUNT(*) > 3 AND SUM(a) > 100", ""),
        ("SELECT 5 HAVING 1", "5"),
        ("SELECT 5 HAVING 0", ""),
        ("SELECT 5 AS x HAVING x > 3", "5"),
        ("SELECT id FROM t HAVING t.id > 2 ORDER BY id", "3;4"),
        ("SELECT t.id FROM t HAVING id > 2 ORDER BY id", "3;4"),
        ("SELECT id FROM t AS q HAVING q.id > 3", "4"),
        ("SELECT id, id FROM t HAVING id > 3", "4,4"),
        ("SELECT id+0 FROM t HAVING id+0 > 3", "E1054"),
        ("SELECT id FROM t HAVING id IN (SELECT 1 UNION SELECT 3) ORDER BY id", "1;3"),
        ("SELECT id FROM t o WHERE EXISTS (SELECT 1 FROM t i HAVING o.id > 3)", "4"),
        ("SELECT id FROM t o WHERE EXISTS (SELECT i.id FROM t i HAVING i.id = o.id + 2) ORDER BY id", "1;2"),
        ("SELECT * FROM t HAVING a > 15 ORDER BY id", "2,20,y;4,40,NULL"),
        ("SELECT id FROM t HAVING id > 1 ORDER BY a DESC LIMIT 1 OFFSET 1", "2"),
        ("SELECT DISTINCT b FROM t HAVING b IS NOT NULL ORDER BY b", "x;y"),
        ("SELECT a, COUNT(*) FROM t GROUP BY a HAVING COUNT(*) > (SELECT 0) ORDER BY a", "NULL,1;10,1;20,1;40,1"),
        ("SELECT 5 WHERE 1 HAVING 0", ""),
        ("SELECT COUNT(*) FROM t HAVING a > 0", "E1054"),
        ("SELECT id FROM t HAVING id > 1 UNION SELECT id FROM t HAVING id < 2 ORDER BY id", "1;2;3;4"),
        ("SELECT b AS id FROM t HAVING id = 'x'", "x;x"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, a INT, b VARCHAR(5))",
        "INSERT INTO t VALUES (1,10,'x'),(2,20,'y'),(3,NULL,'x'),(4,40,NULL)",
        "CREATE TABLE e (id INT PRIMARY KEY, a INT)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Ok(rows) => rows
                .into_iter()
                .map(|row| {
                    row.unwrap()
                        .into_iter()
                        .map(|v| match v {
                            mysql_async::Value::NULL => "NULL".to_string(),
                            mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                            other => format!("{other:?}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect::<Vec<_>>()
                .join(";"),
            Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
            Err(e) => panic!("{sql}: {e}"),
        };
        assert_eq!(got, *want, "{sql}");
    }
}

#[tokio::test]
async fn having_finds_aggregates_inside_expressions() {
    // An aggregate inside a function call, CASE, CAST, BETWEEN, IN, LIKE or
    // IS NULL in HAVING used to fail with "unknown column". Measured on
    // MySQL 8.4; rows as `a,b;c,d`.
    let cases: &[(&str, &str)] = &[
        ("SELECT g, SUM(x) FROM t GROUP BY g HAVING ABS(SUM(x)) > 2 ORDER BY g", "a,-4;b,4;d,10"),
        ("SELECT g FROM t GROUP BY g HAVING ABS(SUM(x)) > 2 ORDER BY g", "a;b;d"),
        ("SELECT g, COUNT(*) c FROM t GROUP BY g HAVING ROUND(AVG(x)) >= 2 ORDER BY g", "b,2;d,1"),
        ("SELECT g FROM t GROUP BY g HAVING CASE WHEN COUNT(*) > 1 THEN MAX(x) ELSE 0 END > 1 ORDER BY g", "b"),
        ("SELECT g FROM t GROUP BY g HAVING CAST(SUM(x) AS SIGNED) BETWEEN -5 AND 3 ORDER BY g", "a;c"),
        ("SELECT g FROM t GROUP BY g HAVING MIN(x) IS NULL OR COALESCE(MAX(x), 0) IN (1, 10) ORDER BY g", "a;d"),
        ("SELECT g FROM t GROUP BY g HAVING GREATEST(MIN(x), 0) = 0 ORDER BY g", "a;c"),
        ("SELECT g FROM t GROUP BY g HAVING CONCAT(g, COUNT(*)) LIKE '%2' ORDER BY g", "a;b;c"),
        ("SELECT 1 FROM t HAVING ABS(SUM(x)) > 2", "1"),
        ("SELECT g, ABS(SUM(x)) s FROM t GROUP BY g HAVING ABS(SUM(x)) > 2 ORDER BY g", "a,4;b,4;d,10"),
        ("SELECT g FROM t GROUP BY g HAVING IFNULL(SUM(x) / COUNT(x), 0) > 1 ORDER BY g", "b;d"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, g VARCHAR(5), x INT)",
        "INSERT INTO t VALUES (1,'a',-5),(2,'a',1),(3,'b',2),(4,'b',2),(5,'c',-1),(6,'c',NULL),(7,'d',10)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(got, *want, "{sql}");
    }
}

#[tokio::test]
async fn column_equals_an_expression_of_other_columns() {
    // `col = <expression of columns>` was taken for a key lookup and its other
    // side evaluated as a constant, which failed with 1054. Generated from
    // MySQL 8.4's answers; rows as `a;b`.
    let cases: &[(&str, &str)] = &[
        ("SELECT id FROM ce WHERE UPPER(a) = b ORDER BY id", "1;3;4"),
        ("SELECT id FROM ce WHERE b = UPPER(a) ORDER BY id", "1;3;4"),
        ("SELECT id FROM ce WHERE a = LOWER(b) ORDER BY id", "1;3;4"),
        ("SELECT id FROM ce WHERE n = m * 2 ORDER BY id", "1;2;4"),
        ("SELECT id FROM ce WHERE m * 2 = n ORDER BY id", "1;2;4"),
        ("SELECT id FROM ce WHERE id = m ORDER BY id", "1;2;3;4"),
        ("SELECT id FROM ce WHERE id = n - m ORDER BY id", "1;2;4"),
        (
            "SELECT id FROM ce WHERE n = m + 1 AND id > 1 ORDER BY id",
            "",
        ),
        ("SELECT COUNT(*) FROM ce WHERE b = UPPER(a)", "3"),
        (
            "SELECT id FROM ce WHERE b = CONCAT(UPPER(a), '') OR id = 2 ORDER BY id",
            "1;2;3;4",
        ),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE ce (id INT PRIMARY KEY, a VARCHAR(5), b VARCHAR(5), n INT, m INT, KEY (b), KEY (n))",
        "INSERT INTO ce VALUES (1,'x','X',2,1),(2,'y','z',4,2),(3,'q','Q',3,3),(4,'w','W',8,4)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(got, *want, "{sql}");
    }
}

#[tokio::test]
async fn arithmetic_overflow_is_1690_as_in_mysql() {
    // (query, rows as `a,b;c,d`, NULL as `NULL`; `E<code>` for an error),
    // measured on MySQL 8.4.
    let cases: &[(&str, &str)] = &[
        ("SELECT 9223372036854775807 + 1", "E1690"),
        ("SELECT -9223372036854775808 - 1", "E1690"),
        ("SELECT 9223372036854775807 * 2", "E1690"),
        ("SELECT 18446744073709551615 + 1", "E1690"),
        ("SELECT 0 - 18446744073709551615", "E1690"),
        ("SELECT CAST(0 AS UNSIGNED) - 1", "E1690"),
        ("SELECT CAST(1 AS UNSIGNED) - 2", "E1690"),
        ("SELECT 1 - CAST(2 AS UNSIGNED)", "E1690"),
        ("SELECT -9223372036854775808 * -1", "E1690"),
        ("SELECT ABS(-9223372036854775808)", "E1690"),
        ("SELECT -9223372036854775808 DIV -1", "E1690"),
        ("SELECT 9223372036854775807 + 1.0", "9223372036854775808.0"),
        ("SELECT 4294967296 * 4294967296", "E1690"),
        ("SELECT b + 1 FROM t WHERE id = 1", "E1690"),
        ("SELECT b - 1 FROM t WHERE id = 2", "E1690"),
        ("SELECT b * 2 FROM t WHERE id = 1", "E1690"),
        ("SELECT u + 1 FROM t WHERE id = 1", "E1690"),
        ("SELECT u - 1 FROM t WHERE id = 2", "E1690"),
        ("SELECT i + 1 FROM t WHERE id = 1", "2147483648"),
        ("SELECT ti + 1 FROM t WHERE id = 1", "128"),
        ("SELECT -b FROM t WHERE id = 2", "E1690"),
        ("SELECT b + 1 FROM t", "E1690"),
        ("SELECT COUNT(*) FROM t WHERE b + 1 > 0", "E1690"),
        ("SELECT SUM(b) FROM t WHERE id = 1 OR id = 1", "9223372036854775807"),
        ("SELECT b + b FROM t WHERE id = 1", "E1690"),
        ("SELECT 2 << 64", "0"),
        ("SELECT CAST(9223372036854775807 AS SIGNED) + 1", "E1690"),
        ("SELECT 9223372036854775807 + CAST(1 AS UNSIGNED)", "9223372036854775808"),
        ("SELECT 18446744073709551615 * 1", "18446744073709551615"),
        ("SELECT 1e308 * 10", "E1690"),
        ("SELECT EXP(1000)", "E1690"),
        ("SELECT 1e308 + 1e308", "E1690"),
        ("SELECT -1e308 * 10", "E1690"),
        ("SELECT 1e308 * -10", "E1690"),
        ("SELECT 1e300 / 1e-300", "E1690"),
        ("SELECT POW(10, 400)", "E1690"),
        ("SELECT POWER(2, 2000)", "E1690"),
        ("SELECT POW(-10, 401)", "E1690"),
        ("SELECT POW(0, -1)", "E1690"),
        ("SELECT LOG(0)", "NULL"),
        ("SELECT SQRT(-1)", "NULL"),
        ("SELECT CAST(7 AS UNSIGNED) % -3", "1"),
        ("SELECT -7 % CAST(3 AS UNSIGNED)", "-1"),
        ("SELECT CAST(5 AS UNSIGNED) + -1", "4"),
        ("SELECT CAST(5 AS UNSIGNED) + -6", "E1690"),
        ("SELECT CAST(5 AS UNSIGNED) * -1", "E1690"),
        ("SELECT CAST(0 AS UNSIGNED) * -1", "0"),
        ("SELECT -1 * CAST(0 AS UNSIGNED)", "0"),
        ("SELECT CAST(5 AS UNSIGNED) - -1", "6"),
        ("SELECT -5 + CAST(3 AS UNSIGNED)", "E1690"),
        ("SELECT -5 + CAST(9 AS UNSIGNED)", "4"),
        ("SELECT CAST(18446744073709551615 AS UNSIGNED) - CAST(18446744073709551615 AS UNSIGNED)", "0"),
        ("SELECT CAST(10 AS UNSIGNED) - CAST(11 AS UNSIGNED)", "E1690"),
        ("SELECT CAST(4294967296 AS UNSIGNED) * CAST(4294967296 AS UNSIGNED)", "E1690"),
        ("SELECT CAST(7 AS UNSIGNED) DIV -2", "E1690"),
        ("SELECT 18446744073709551615 DIV 1", "18446744073709551615"),
        ("SELECT 18446744073709551615 / 1", "18446744073709551615.0000"),
        ("SELECT 1.5 + CAST(1 AS UNSIGNED)", "2.5"),
        ("SELECT CAST(-1 AS UNSIGNED)", "18446744073709551615"),
        ("SELECT ABS(-9223372036854775807)", "9223372036854775807"),
        ("SELECT ABS(CAST(18446744073709551615 AS UNSIGNED))", "18446744073709551615"),
        ("SELECT -CAST(1 AS UNSIGNED)", "-1"),
        ("SELECT -CAST(0 AS UNSIGNED)", "0"),
        ("SELECT 1 << 63", "9223372036854775808"),
        ("SELECT 1 << 64", "0"),
        ("SELECT 2 << 64", "0"),
        ("SELECT 1 << 65", "0"),
        ("SELECT 256 >> 64", "0"),
        ("SELECT 1 << -1", "0"),
        ("SELECT ROUND(9223372036854775807, -1)", "E1690"),
        ("SELECT TRUNCATE(9223372036854775807, -1)", "9223372036854775800"),
        ("SELECT SUM(b) FROM t", "-1"),
        ("SELECT SUM(b) + 0 FROM t WHERE id = 1", "9223372036854775807"),
        ("SELECT b + 1 FROM t WHERE id = 99", ""),
        ("SELECT IF(b > 0, 0, b + 1) FROM t WHERE id = 1", "0"),
        ("SELECT b + 1 > 0 OR 1 FROM t WHERE id = 1", "E1690"),
        ("SELECT u * 1 FROM t WHERE id = 1", "18446744073709551615"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, b BIGINT, u BIGINT UNSIGNED, i INT, ti TINYINT, \
         dc DECIMAL(65,0))",
        "INSERT INTO t VALUES (1, 9223372036854775807, 18446744073709551615, 2147483647, 127, 1), \
         (2, -9223372036854775808, 0, -2147483648, -128, 2)",
        "CREATE TABLE d (id INT PRIMARY KEY, b BIGINT, i INT, ti TINYINT, u INT UNSIGNED)",
        "INSERT INTO d VALUES (1, 1, 1, 1, 1)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let code = |r: Result<(), mysql_async::Error>| match r {
        Ok(()) => 0,
        Err(mysql_async::Error::Server(e)) => e.code,
        Err(e) => panic!("{e}"),
    };
    for (sql, want) in cases {
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Ok(rows) => rows
                .into_iter()
                .map(|row| {
                    row.unwrap()
                        .into_iter()
                        .map(|v| match v {
                            mysql_async::Value::NULL => "NULL".to_string(),
                            mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                            other => format!("{other:?}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect::<Vec<_>>()
                .join(";"),
            Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
            Err(e) => panic!("{sql}: {e}"),
        };
        assert_eq!(got, *want, "{sql}");
    }

    // Writes: an overflowing expression is 1690 even under IGNORE; a value
    // its column cannot hold stays 1264.
    for (sql, want) in [
        ("UPDATE d SET b = 9223372036854775807 + 1", 1690),
        ("UPDATE d SET b = b + 9223372036854775807", 1690),
        ("UPDATE d SET u = u - 2", 1690),
        ("UPDATE IGNORE d SET b = 9223372036854775807 + 1", 1690),
        ("UPDATE d SET i = 2147483648", 1264),
        ("UPDATE d SET ti = ti + 200", 1264),
        (
            "INSERT INTO d VALUES (2, 9223372036854775807 + 1, 0, 0, 0)",
            1690,
        ),
        (
            "INSERT INTO d VALUES (6, 0, 0, 0, CAST(0 AS UNSIGNED) - 1)",
            1690,
        ),
        (
            "INSERT IGNORE INTO d VALUES (7, 9223372036854775807 + 1, 0, 0, 0)",
            1690,
        ),
        ("INSERT INTO d VALUES (3, 0, 2147483647 + 1, 0, 0)", 1264),
        ("INSERT INTO d VALUES (5, 0, 0, 0, 0 - 1)", 1264),
    ] {
        assert_eq!(code(c.query_drop(sql).await), want, "{sql}");
    }
    let rows: Vec<(i64, i64, i64, i64, u64)> = c.query("SELECT * FROM d").await.unwrap();
    assert_eq!(rows, vec![(1, 1, 1, 1, 1)]);
}

#[tokio::test]
async fn a_tls_connection_answers_every_command_in_full() {
    // A client that sends its TLS hello right behind the SSL request, as
    // mysql_async does, could not connect: the server fed the handshake the
    // SSL request again. And each packet went to the TLS stream as it was
    // written, a record and a socket write per row; it is buffered now, as
    // the plain path is, and drained by the flush that ends every command --
    // so every kind of answer must still arrive whole, and promptly.
    let server = TestServer::start_with_tls().await;
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(server.port)
        .user(Some("root"))
        .prefer_socket(false)
        .ssl_opts(Some(
            mysql_async::SslOpts::default().with_danger_accept_invalid_certs(true),
        ));
    let run = async {
        // With `ssl_opts` the client requires TLS: it does not fall back.
        let mut c = mysql_async::Conn::new(opts).await.expect("TLS connect");
        c.query_drop("CREATE TABLE t (id INT PRIMARY KEY, pad VARCHAR(64))")
            .await
            .unwrap();
        // Several result-buffer sizes' worth of rows, so the answer is written
        // in more than one part.
        for start in (0..5000).step_by(1000) {
            let values: Vec<String> = (start..start + 1000)
                .map(|i| format!("({i}, '{}')", "x".repeat(40)))
                .collect();
            c.query_drop(format!("INSERT INTO t VALUES {}", values.join(",")))
                .await
                .unwrap();
        }
        let rows: Vec<(i64, String)> = c.query("SELECT id, pad FROM t ORDER BY id").await.unwrap();
        assert_eq!(rows.len(), 5000);
        assert_eq!(
            rows.iter().map(|r| r.0).sum::<i64>(),
            (0..5000).sum::<i64>()
        );
        // Small answers, one after another: each must arrive without waiting
        // for the next command.
        for i in 0..50 {
            let n: Option<i64> = c
                .exec_first("SELECT id FROM t WHERE id = ?", (i,))
                .await
                .unwrap();
            assert_eq!(n, Some(i));
        }
        let err = c.query_drop("SELECT * FROM missing").await.unwrap_err();
        assert!(err.to_string().contains("missing"), "{err}");
        let after: Option<i64> = c.query_first("SELECT COUNT(*) FROM t").await.unwrap();
        assert_eq!(after, Some(5000));
        c.disconnect().await.unwrap();
    };
    tokio::time::timeout(std::time::Duration::from_secs(60), run)
        .await
        .expect("a TLS answer never arrived");
}

/// `COM_RESET_CONNECTION` -- what a pool sends before it hands a connection
/// to its next user (`mysql_async` does on every return) -- starts the
/// session afresh, as MySQL does: the transaction rolled back, variables,
/// `sql_mode`, `LAST_INSERT_ID`, prepared statements and table locks gone,
/// the user and the database kept. It used to be answered with an OK and
/// nothing else, so the next user of a pooled connection got the last one's
/// session.
#[tokio::test]
async fn reset_connection_starts_the_session_afresh() {
    let srv = TestServer::start().await;
    let mut other = srv.conn().await;
    other
        .query_drop("CREATE TABLE rc (id INT PRIMARY KEY AUTO_INCREMENT, v INT)")
        .await
        .unwrap();

    let mut c = srv.conn().await;
    for sql in [
        "USE elyra",
        "SET @v = 42",
        "SET sql_mode = 'ANSI_QUOTES'",
        "INSERT INTO rc (v) VALUES (1)",
        "PREPARE s FROM 'SELECT 1'",
        "START TRANSACTION",
        "INSERT INTO rc (v) VALUES (2)",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
    assert!(c.reset().await.unwrap(), "COM_RESET_CONNECTION is sent");

    let v: Option<Option<i64>> = c.query_first("SELECT @v").await.unwrap();
    assert_eq!(v, Some(None), "user variables are gone");
    let mode: Option<String> = c.query_first("SELECT @@sql_mode").await.unwrap();
    assert!(
        !mode.unwrap().contains("ANSI_QUOTES"),
        "sql_mode is the default"
    );
    let id: Option<i64> = c.query_first("SELECT LAST_INSERT_ID()").await.unwrap();
    assert_eq!(id, Some(0));
    let gone = c.query_drop("EXECUTE s").await.unwrap_err();
    assert!(
        matches!(gone, mysql_async::Error::Server(ref e) if e.code == 1243),
        "{gone:?}"
    );
    let db: Option<String> = c.query_first("SELECT DATABASE()").await.unwrap();
    assert_eq!(db.as_deref(), Some("elyra"), "the database is kept");
    for conn in [&mut c, &mut other] {
        let n: Option<i64> = conn.query_first("SELECT COUNT(*) FROM rc").await.unwrap();
        assert_eq!(n, Some(1), "the open transaction was rolled back");
    }

    // A table lock goes with the session.
    c.query_drop("LOCK TABLES rc WRITE").await.unwrap();
    assert!(c.reset().await.unwrap());
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        other.query_drop("INSERT INTO rc (v) VALUES (3)"),
    )
    .await
    .expect("the lock was released")
    .unwrap();
}

/// `mysql.user` (and the other `mysql` grant tables) were readable by any
/// account: no password hash -- `authentication_string` is empty -- but
/// every account's name and privileges. Refused now as MySQL refuses them,
/// 1142, over the text and the binary protocol; global SELECT reads them.
/// The host is the client's, as `USER()` gives it.
#[tokio::test]
async fn the_mysql_grant_tables_are_refused_without_select() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE USER gt_v IDENTIFIED BY 'passw0rd1'",
        "CREATE USER gt_g IDENTIFIED BY 'passw0rd1'",
        "GRANT SELECT ON *.* TO gt_g",
    ] {
        root.query_drop(sql).await.unwrap();
    }
    let mut v = srv.conn_as("gt_v", "passw0rd1").await;
    let host: String = v.query_first("SELECT USER()").await.unwrap().unwrap();
    let host = host.rsplit('@').next().unwrap().to_string();
    for table in ["user", "db", "role_edges", "default_roles"] {
        let sql = format!("SELECT COUNT(*) FROM mysql.{table}");
        let expected = (
            1142,
            format!("SELECT command denied to user 'gt_v'@'{host}' for table '{table}'"),
        );
        for error in [
            v.query_drop(sql.as_str()).await.unwrap_err(),
            v.exec_drop(sql.as_str(), ()).await.unwrap_err(),
        ] {
            match error {
                mysql_async::Error::Server(e) => assert_eq!((e.code, e.message), expected),
                other => panic!("{other:?}"),
            }
        }
    }
    let mut g = srv.conn_as("gt_g", "passw0rd1").await;
    let n: i64 = g
        .exec_first("SELECT COUNT(*) FROM mysql.user WHERE User LIKE 'gt%'", ())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 2);
}

/// A connection's active roles are the ones granted when it logged in, as in
/// MySQL with `activate_all_roles_on_login=ON`: a role granted later does not
/// count until `SET ROLE` or a new login (`COM_CHANGE_USER` is one), and
/// `COM_RESET_CONNECTION`, which is none, keeps what was active. A role
/// granted to a connected account used to count at once, and a reset used to
/// activate every role again.
#[tokio::test]
async fn roles_are_activated_at_login_and_kept_by_a_reset() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE TABLE wr_t (id INT)",
        "CREATE USER wr_u IDENTIFIED BY 'passw0rd1'",
        "CREATE ROLE wr_a, 'wr_b'@'localhost'",
        "GRANT SELECT ON wr_t TO wr_a",
        "GRANT INSERT ON wr_t TO 'wr_b'@'localhost'",
        "GRANT wr_a TO wr_u",
    ] {
        root.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
    async fn roles(c: &mut mysql_async::Conn) -> String {
        c.query_first("SELECT CURRENT_ROLE()")
            .await
            .unwrap()
            .unwrap()
    }
    let insert = "INSERT INTO wr_t VALUES (1)";
    let mut u = srv.conn_as("wr_u", "passw0rd1").await;
    assert_eq!(roles(&mut u).await, "`wr_a`@`%`");
    root.query_drop("GRANT 'wr_b'@'localhost' TO wr_u")
        .await
        .unwrap();
    assert_eq!(roles(&mut u).await, "`wr_a`@`%`");
    assert!(u.query_drop(insert).await.is_err());

    // A reset is no login: the active roles stay, SET ROLE's too.
    assert!(u.reset().await.unwrap());
    assert_eq!(roles(&mut u).await, "`wr_a`@`%`");
    assert!(u.query_drop(insert).await.is_err());
    u.query_drop("SET ROLE NONE").await.unwrap();
    assert!(u.reset().await.unwrap());
    assert_eq!(roles(&mut u).await, "NONE");
    assert!(u.query_drop("SELECT * FROM wr_t").await.is_err());

    // A change of user is a login: every role granted now.
    u.change_user(
        mysql_async::ChangeUserOpts::default()
            .with_user(Some("wr_u".into()))
            .with_pass(Some("passw0rd1".into())),
    )
    .await
    .unwrap();
    assert_eq!(roles(&mut u).await, "`wr_a`@`%`,`wr_b`@`localhost`");
    u.query_drop(insert).await.unwrap();
    let mut fresh = srv.conn_as("wr_u", "passw0rd1").await;
    assert_eq!(roles(&mut fresh).await, "`wr_a`@`%`,`wr_b`@`localhost`");

    // A revoke applies to the next statement, though the role is listed.
    root.query_drop("REVOKE 'wr_b'@'localhost' FROM wr_u")
        .await
        .unwrap();
    assert!(u.query_drop(insert).await.is_err());
    assert_eq!(roles(&mut u).await, "`wr_a`@`%`,`wr_b`@`localhost`");
}

/// `COM_CHANGE_USER` authenticates the new user and gives it a new session.
/// It used to be answered with an OK: the client believed it had changed
/// user, while the session went on as the old one -- with its privileges --
/// and no password was checked.
#[tokio::test]
async fn change_user_authenticates_the_new_user() {
    let srv = TestServer::start_with_tiers(&[
        ("admin", "adminpw", elyra_core::Privilege::Admin),
        ("reader", "readerpw", elyra_core::Privilege::Read),
    ])
    .await;
    let mut c = srv.conn_as("admin", "adminpw").await;
    c.query_drop("CREATE TABLE cu (id INT)").await.unwrap();
    c.query_drop("SET @v = 1").await.unwrap();

    c.change_user(
        mysql_async::ChangeUserOpts::default()
            .with_user(Some("reader".into()))
            .with_pass(Some("readerpw".into()))
            .with_db_name(Some("elyra".into())),
    )
    .await
    .unwrap();
    let (user, db): (String, String) = c
        .query_first("SELECT USER(), DATABASE()")
        .await
        .unwrap()
        .unwrap();
    assert!(user.starts_with("reader@"), "{user}");
    assert_eq!(db, "elyra");
    let v: Option<Option<i64>> = c.query_first("SELECT @v").await.unwrap();
    assert_eq!(v, Some(None), "the old session's variables are gone");
    let denied = c.query_drop("INSERT INTO cu VALUES (1)").await.unwrap_err();
    assert!(
        matches!(denied, mysql_async::Error::Server(ref e) if e.code == 1142
            && e.message == "INSERT command denied to user 'reader'@'localhost' for table 'cu'"),
        "the reader's privileges apply: {denied:?}"
    );

    // Back to the admin, then a wrong password: refused, and the connection
    // ends, as the session it had is gone.
    c.change_user(
        mysql_async::ChangeUserOpts::default()
            .with_user(Some("admin".into()))
            .with_pass(Some("adminpw".into())),
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO cu VALUES (1)").await.unwrap();
    let refused = c
        .change_user(
            mysql_async::ChangeUserOpts::default()
                .with_user(Some("reader".into()))
                .with_pass(Some("wrong".into())),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(refused, mysql_async::Error::Server(ref e) if e.code == 1045),
        "{refused:?}"
    );
    assert!(c.query_drop("SELECT 1").await.is_err());
}

/// The case that matters: a pooled connection handed to its next user. A
/// `mysql_async` pool resets a connection as it takes it back; the next
/// `get_conn` must not see the last user's session.
#[tokio::test]
async fn a_pooled_connection_comes_back_clean() {
    let srv = TestServer::start().await;
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(srv.port)
        .user(Some("root"))
        .prefer_socket(false)
        .pool_opts(
            mysql_async::PoolOpts::default()
                .with_constraints(mysql_async::PoolConstraints::new(1, 1).unwrap()),
        );
    let pool = mysql_async::Pool::new(opts);
    let first_id = {
        let mut c = pool.get_conn().await.unwrap();
        c.query_drop("SET @tenant = 'first', sql_mode = 'ANSI_QUOTES'")
            .await
            .unwrap();
        c.id()
    };
    let mut c = pool.get_conn().await.unwrap();
    assert_eq!(c.id(), first_id, "the same connection, back from the pool");
    let (tenant, mode): (Option<String>, String) = c
        .query_first("SELECT @tenant, @@sql_mode")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tenant, None);
    assert!(!mode.contains("ANSI_QUOTES"), "{mode}");
    drop(c);
    pool.disconnect().await.unwrap();
}

/// A connection that asks for found rows (`CLIENT_FOUND_ROWS`), as Django,
/// Rails' mysql2 and Connector/J do by default.
async fn found_rows_conn(srv: &TestServer) -> mysql_async::Conn {
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(srv.port)
        .user(Some("root"))
        .prefer_socket(false)
        .client_found_rows(true);
    mysql_async::Conn::new(opts).await.expect("connect")
}

/// With `CLIENT_FOUND_ROWS`, an UPDATE counts the rows it matched, not only
/// those it changed, and so does an `ON DUPLICATE KEY UPDATE` that leaves a
/// row as it was -- as MySQL 8.4 does, every count below taken from it. The
/// flag was never negotiated: a Django `save()` of an unchanged row got 0,
/// took the row for missing, and INSERTed it into a duplicate-key error.
#[tokio::test]
async fn found_rows_clients_get_the_rows_an_update_matched() {
    let srv = TestServer::start().await;
    let mut plain = srv.conn().await;
    let mut found = found_rows_conn(&srv).await;
    plain
        .query_drop("CREATE TABLE fr (id INT PRIMARY KEY, v INT, u INT, UNIQUE KEY (u))")
        .await
        .unwrap();
    plain
        .query_drop("INSERT INTO fr VALUES (1, 10, 1), (2, 20, 2), (3, 30, 3)")
        .await
        .unwrap();

    // (statement, rows without the flag, rows with it)
    let cases: &[(&str, u64, u64)] = &[
        ("UPDATE fr SET v = 10 WHERE id = 1", 0, 1),
        ("UPDATE fr SET v = v WHERE id IN (1, 2, 3)", 0, 3),
        ("UPDATE fr SET v = v WHERE id > 100", 0, 0),
        (
            "INSERT INTO fr VALUES (1, 10, 1) ON DUPLICATE KEY UPDATE v = 10",
            0,
            1,
        ),
        (
            "INSERT INTO fr VALUES (4, 4, 4), (4, 4, 4) ON DUPLICATE KEY UPDATE v = 4",
            1,
            2,
        ),
        // A row UPDATE IGNORE leaves as it was after a duplicate still matched.
        ("UPDATE IGNORE fr SET u = 1 WHERE id = 2", 0, 1),
    ];
    for (sql, want_plain, want_found) in cases {
        for (c, want, who) in [
            (&mut plain, *want_plain, "plain"),
            (&mut found, *want_found, "found rows"),
        ] {
            c.query_drop(*sql).await.unwrap();
            assert_eq!(c.affected_rows(), want, "{who}: {sql}");
            let row_count: i64 = c.query_first("SELECT ROW_COUNT()").await.unwrap().unwrap();
            assert_eq!(row_count, want as i64, "{who}: ROW_COUNT() after {sql}");
            // Put the upsert's new row back so both connections see the same.
            c.query_drop("DELETE FROM fr WHERE id = 4").await.unwrap();
        }
    }

    // A multi-table UPDATE counts each target row once.
    plain
        .query_drop("CREATE TABLE fr2 (id INT PRIMARY KEY, x INT)")
        .await
        .unwrap();
    plain
        .query_drop("INSERT INTO fr2 VALUES (1, 1), (2, 2)")
        .await
        .unwrap();
    found
        .query_drop("UPDATE fr JOIN fr2 ON fr.id = fr2.id SET fr.v = fr.v + 1, fr2.x = fr2.x")
        .await
        .unwrap();
    assert_eq!(found.affected_rows(), 4);
    assert_eq!(found.info(), "Rows matched: 4  Changed: 2  Warnings: 0");

    // The binary protocol too.
    found
        .exec_drop("UPDATE fr SET v = ? WHERE id = ?", (11, 1))
        .await
        .unwrap();
    assert_eq!(found.affected_rows(), 1);
    assert_eq!(found.info(), "Rows matched: 1  Changed: 0  Warnings: 0");
}

/// The OK packet carries the info text MySQL sends with it, as MySQL 8.4
/// words it for these statements; the mysql client prints it under "Query
/// OK". Warnings are 0: none are recorded (`SHOW WARNINGS` is empty).
#[tokio::test]
async fn ok_packets_carry_mysqls_info() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    let cases: &[(&str, u64, &str)] = &[
        (
            "CREATE TABLE oi (id INT PRIMARY KEY, v INT, u INT, UNIQUE KEY (u))",
            0,
            "",
        ),
        ("INSERT INTO oi VALUES (1, 10, 1)", 1, ""),
        (
            "INSERT INTO oi VALUES (2, 20, 2), (3, 30, 3)",
            2,
            "Records: 2  Duplicates: 0  Warnings: 0",
        ),
        (
            "INSERT INTO oi VALUES (4, 1, 4), (4, 2, 4) ON DUPLICATE KEY UPDATE v = 2",
            3,
            "Records: 2  Duplicates: 1  Warnings: 0",
        ),
        (
            "INSERT IGNORE INTO oi VALUES (1, 0, 1), (6, 0, 6), (7, 0, 2)",
            1,
            "Records: 3  Duplicates: 2  Warnings: 2",
        ),
        (
            "REPLACE INTO oi VALUES (6, 1, 6), (8, 1, 8), (9, 1, 3)",
            5,
            "Records: 3  Duplicates: 2  Warnings: 0",
        ),
        (
            "UPDATE oi SET v = 0 WHERE id < 3",
            2,
            "Rows matched: 2  Changed: 2  Warnings: 0",
        ),
        (
            "UPDATE oi SET v = 0 WHERE id < 3",
            0,
            "Rows matched: 2  Changed: 0  Warnings: 0",
        ),
        ("DELETE FROM oi WHERE id = 9", 1, ""),
        ("CREATE TABLE oi2 (id INT PRIMARY KEY, x INT)", 0, ""),
        (
            "INSERT INTO oi2 SELECT id, v FROM oi",
            5,
            "Records: 5  Duplicates: 0  Warnings: 0",
        ),
        (
            "INSERT INTO oi2 SELECT id, v FROM oi WHERE 1 = 0",
            0,
            "Records: 0  Duplicates: 0  Warnings: 0",
        ),
        (
            "CREATE TABLE oi3 AS SELECT id, v FROM oi",
            5,
            "Records: 5  Duplicates: 0  Warnings: 0",
        ),
        (
            "ALTER TABLE oi3 ADD COLUMN z INT",
            0,
            "Records: 0  Duplicates: 0  Warnings: 0",
        ),
        (
            "CREATE INDEX oi3_v ON oi3 (v)",
            0,
            "Records: 0  Duplicates: 0  Warnings: 0",
        ),
        (
            "DROP INDEX oi3_v ON oi3",
            0,
            "Records: 0  Duplicates: 0  Warnings: 0",
        ),
        ("ALTER TABLE oi3 RENAME TO oi4", 0, ""),
        ("TRUNCATE TABLE oi4", 0, ""),
    ];
    for (sql, rows, info) in cases {
        c.query_drop(*sql).await.unwrap();
        assert_eq!(c.affected_rows(), *rows, "{sql}");
        assert_eq!(c.info(), *info, "{sql}");
    }
    // DDL leaves ROW_COUNT() at 0, as MySQL's does; DROP INDEX left -1.
    c.query_drop("CREATE INDEX oi4_v ON oi4 (v)").await.unwrap();
    c.query_drop("DROP INDEX oi4_v ON oi4").await.unwrap();
    let row_count: i64 = c.query_first("SELECT ROW_COUNT()").await.unwrap().unwrap();
    assert_eq!(row_count, 0);
}

/// The id an INSERT into `ao` was given.
async fn next_ao_id(c: &mut mysql_async::Conn) -> u64 {
    c.query_drop("INSERT INTO ao (v) VALUES (0)").await.unwrap();
    c.last_insert_id().unwrap()
}

/// Table options as ALTER TABLE specifications, which were syntax errors
/// (1064): Laravel writes `alter table t comment = '...'` for
/// `$table->comment()` and `auto_increment = n` for `->from(n)`, phpMyAdmin
/// dumps `MODIFY ... AUTO_INCREMENT, AUTO_INCREMENT=n`. The counter and the
/// comment take effect as in MySQL 8.4, every value below taken from it; the
/// engine, character set and row format change nothing here.
#[tokio::test]
async fn alter_table_options_apply_as_in_mysql() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE ao (id INT NOT NULL AUTO_INCREMENT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    assert_eq!(next_ao_id(&mut c).await, 1);

    c.query_drop("ALTER TABLE ao AUTO_INCREMENT = 100")
        .await
        .unwrap();
    assert_eq!(c.info(), "Records: 0  Duplicates: 0  Warnings: 0");
    assert_eq!(next_ao_id(&mut c).await, 100);
    // No lower than one past the largest id.
    c.query_drop("ALTER TABLE ao AUTO_INCREMENT = 5")
        .await
        .unwrap();
    assert_eq!(next_ao_id(&mut c).await, 101);
    // Lower than the counter is fine once the rows above are gone.
    c.query_drop("DELETE FROM ao WHERE id > 1").await.unwrap();
    c.query_drop("ALTER TABLE ao AUTO_INCREMENT = 50")
        .await
        .unwrap();
    assert_eq!(next_ao_id(&mut c).await, 50);

    // phpMyAdmin's form, with another specification before it.
    c.query_drop("ALTER TABLE `ao` MODIFY `id` INT NOT NULL AUTO_INCREMENT, AUTO_INCREMENT=1000")
        .await
        .unwrap();
    assert_eq!(next_ao_id(&mut c).await, 1000);

    // Laravel's, over the binary protocol as its native prepares send it.
    c.exec_drop("alter table `ao` comment = 'Orders, archived'", ())
        .await
        .unwrap();
    c.exec_drop("alter table `ao` auto_increment = 2000", ())
        .await
        .unwrap();
    assert_eq!(next_ao_id(&mut c).await, 2000);

    let row: (String, i64) = c
        .query_first(
            "SELECT TABLE_COMMENT, AUTO_INCREMENT FROM information_schema.TABLES \
             WHERE TABLE_NAME = 'ao'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row, ("Orders, archived".to_string(), 2001));
    let (_, ddl): (String, String) = c
        .query_first("SHOW CREATE TABLE ao")
        .await
        .unwrap()
        .unwrap();
    assert!(
        ddl.ends_with(
            ") ENGINE=InnoDB AUTO_INCREMENT=2001 DEFAULT CHARSET=utf8mb4 \
             COLLATE=utf8mb4_0900_ai_ci COMMENT='Orders, archived'"
        ),
        "{ddl}"
    );

    // Options that change nothing here, alone or together.
    for sql in [
        "ALTER TABLE ao ENGINE = InnoDB",
        "ALTER TABLE ao ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
        "ALTER TABLE ao CHARACTER SET utf8mb4, ROW_FORMAT = DYNAMIC",
        "ALTER TABLE ao STATS_PERSISTENT = 0, PACK_KEYS = 1, CHECKSUM = 1",
        "ALTER TABLE ao FORCE",
        "ALTER TABLE ao ENGINE=InnoDB, ALGORITHM=COPY",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!(c.info(), "Records: 0  Duplicates: 0  Warnings: 0", "{sql}");
    }
    // An empty comment removes it, as in MySQL.
    c.query_drop("ALTER TABLE ao COMMENT ''").await.unwrap();
    let comment: String = c
        .query_first("SELECT TABLE_COMMENT FROM information_schema.TABLES WHERE TABLE_NAME = 'ao'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(comment, "");

    // As for any ALTER, a missing table is 1146.
    let err = c
        .query_drop("ALTER TABLE no_such_table COMMENT = 'x'")
        .await
        .unwrap_err();
    match err {
        mysql_async::Error::Server(e) => assert_eq!(e.code, 1146),
        other => panic!("expected 1146, got {other:?}"),
    }
}

/// A CREATE TABLE's `AUTO_INCREMENT` and `COMMENT` were dropped with the other
/// table options: the counter started at 1, so a dump of a table whose last
/// rows had been deleted gave their ids out again once restored. They are
/// kept now, written back by SHOW CREATE TABLE, and the comment follows the
/// table through RENAME and LIKE and goes with DROP, as in MySQL.
#[tokio::test]
async fn create_table_keeps_its_counter_and_comment() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE ct (id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, n INT) \
         ENGINE=InnoDB AUTO_INCREMENT=10 DEFAULT CHARSET=utf8mb4 COMMENT='it''s kept'",
    )
    .await
    .unwrap();
    let row_count: i64 = c.query_first("SELECT ROW_COUNT()").await.unwrap().unwrap();
    assert_eq!(row_count, 0);
    c.query_drop("INSERT INTO ct (n) VALUES (1)").await.unwrap();
    assert_eq!(c.last_insert_id(), Some(10));

    // IF NOT EXISTS on an existing table changes nothing.
    c.query_drop("CREATE TABLE IF NOT EXISTS ct (id INT) AUTO_INCREMENT=500 COMMENT='no'")
        .await
        .unwrap();
    c.query_drop("INSERT INTO ct (n) VALUES (2)").await.unwrap();
    assert_eq!(c.last_insert_id(), Some(11));

    // SHOW CREATE TABLE recreates the counter and the comment.
    let (_, ddl): (String, String) = c
        .query_first("SHOW CREATE TABLE ct")
        .await
        .unwrap()
        .unwrap();
    assert!(
        ddl.ends_with(
            ") ENGINE=InnoDB AUTO_INCREMENT=12 DEFAULT CHARSET=utf8mb4 \
             COLLATE=utf8mb4_0900_ai_ci COMMENT='it''s kept'"
        ),
        "{ddl}"
    );
    c.query_drop("DROP TABLE ct").await.unwrap();
    c.query_drop(ddl.as_str()).await.unwrap();
    c.query_drop("INSERT INTO ct (n) VALUES (3)").await.unwrap();
    assert_eq!(c.last_insert_id(), Some(12));

    let comment = |name: &'static str| {
        format!("SELECT TABLE_COMMENT FROM information_schema.TABLES WHERE TABLE_NAME = '{name}'")
    };
    c.query_drop("RENAME TABLE ct TO ct2").await.unwrap();
    let kept: String = c.query_first(comment("ct2")).await.unwrap().unwrap();
    assert_eq!(kept, "it's kept");
    c.query_drop("CREATE TABLE ct3 LIKE ct2").await.unwrap();
    let copied: String = c.query_first(comment("ct3")).await.unwrap().unwrap();
    assert_eq!(copied, "it's kept");
    c.query_drop("DROP TABLE ct2").await.unwrap();
    c.query_drop("CREATE TABLE ct2 (id INT)").await.unwrap();
    let gone: String = c.query_first(comment("ct2")).await.unwrap().unwrap();
    assert_eq!(gone, "");
}

/// A table's collation reaches its text columns, as in MySQL 8.4 (every value
/// below taken from it): `CREATE TABLE ... COLLATE=utf8mb4_bin` was dropped
/// with the other table options, so its columns compared case-insensitively
/// -- `WHERE s = 'A'` matched 'a', and a UNIQUE key or a text primary key
/// refused 'A' next to 'a'.
#[tokio::test]
async fn a_tables_collation_reaches_its_columns() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    async fn collations(c: &mut mysql_async::Conn, table: &str) -> Vec<(String, Option<String>)> {
        c.exec(
            "SELECT COLUMN_NAME, COLLATION_NAME FROM information_schema.COLUMNS \
             WHERE TABLE_NAME = ? ORDER BY ORDINAL_POSITION",
            (table,),
        )
        .await
        .unwrap()
    }
    let bin = Some("utf8mb4_bin".to_string());
    let ai = Some("utf8mb4_0900_ai_ci".to_string());

    c.query_drop(
        "CREATE TABLE tb (k VARCHAR(10) PRIMARY KEY, s VARCHAR(10), e ENUM('a','A'), \
         own VARCHAR(10) COLLATE utf8mb4_0900_ai_ci, cs VARCHAR(10) CHARACTER SET utf8mb4, \
         j JSON, n INT, UNIQUE KEY us (s)) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin",
    )
    .await
    .unwrap();
    assert_eq!(
        collations(&mut c, "tb").await,
        vec![
            ("k".into(), bin.clone()),
            ("s".into(), bin.clone()),
            ("e".into(), bin.clone()),
            // Its own COLLATE, or its own CHARACTER SET's default, wins.
            ("own".into(), ai.clone()),
            ("cs".into(), ai.clone()),
            // JSON has no collation in MySQL.
            ("j".into(), None),
            ("n".into(), None),
        ]
    );
    let table: String = c
        .query_first(
            "SELECT TABLE_COLLATION FROM information_schema.TABLES WHERE TABLE_NAME = 'tb'",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(table, "utf8mb4_bin");
    // 'a' and 'A' are two values, in the key and in the UNIQUE index.
    c.query_drop("INSERT INTO tb (k, s, own) VALUES ('a', 'a', 'a'), ('A', 'A', 'x')")
        .await
        .unwrap();
    let exact: i64 = c
        .query_first("SELECT COUNT(*) FROM tb WHERE s = 'A'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exact, 1);
    let folded: i64 = c
        .query_first("SELECT COUNT(*) FROM tb WHERE own = 'A'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(folded, 1);

    // ALTER sets the table's collation for what comes after: a column the
    // same statement adds takes it, the existing ones keep theirs, and a
    // non-key text column redefined without a collation takes it.
    c.query_drop("CREATE TABLE ta (id INT PRIMARY KEY, s VARCHAR(10)) CHARSET=utf8mb4")
        .await
        .unwrap();
    c.query_drop(
        "ALTER TABLE ta DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin, ADD COLUMN v VARCHAR(10)",
    )
    .await
    .unwrap();
    assert_eq!(
        collations(&mut c, "ta").await,
        vec![
            ("id".into(), None),
            ("s".into(), ai.clone()),
            ("v".into(), bin.clone())
        ]
    );
    c.query_drop("ALTER TABLE ta MODIFY s VARCHAR(20)")
        .await
        .unwrap();
    assert_eq!(collations(&mut c, "ta").await[1], ("s".into(), bin.clone()));
    // LIKE copies it; DROP takes it away with the table.
    c.query_drop("CREATE TABLE tl LIKE ta").await.unwrap();
    c.query_drop("ALTER TABLE tl ADD COLUMN w VARCHAR(10)")
        .await
        .unwrap();
    assert_eq!(collations(&mut c, "tl").await[3], ("w".into(), bin.clone()));
    c.query_drop("DROP TABLE tl").await.unwrap();
    c.query_drop("CREATE TABLE tl (w VARCHAR(10))")
        .await
        .unwrap();
    assert_eq!(collations(&mut c, "tl").await[0], ("w".into(), ai.clone()));

    // SHOW CREATE TABLE writes both back, and replaying it gives them back.
    let (_, ddl): (String, String) = c
        .query_first("SHOW CREATE TABLE ta")
        .await
        .unwrap()
        .unwrap();
    assert!(ddl.contains("`s` varchar(20) COLLATE utf8mb4_bin"), "{ddl}");
    assert!(
        ddl.ends_with(") ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin"),
        "{ddl}"
    );
    c.query_drop("DROP TABLE ta").await.unwrap();
    c.query_drop(ddl.as_str()).await.unwrap();
    c.query_drop("ALTER TABLE ta ADD COLUMN x VARCHAR(10)")
        .await
        .unwrap();
    assert_eq!(
        collations(&mut c, "ta").await,
        vec![
            ("id".into(), None),
            ("s".into(), bin.clone()),
            ("v".into(), bin.clone()),
            ("x".into(), bin.clone())
        ]
    );
}

/// `ALTER TABLE ... CONVERT TO CHARACTER SET` converts every text column and
/// the table, as in MySQL. A collation change that leaves a UNIQUE index with
/// two rows of one value is MySQL's 1062 and changes nothing -- `MODIFY ...
/// COLLATE` used to go through, keep one entry for both rows, and lose the
/// other from lookups by that value.
#[tokio::test]
async fn converting_a_tables_collation_checks_its_unique_keys() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE cv (id INT PRIMARY KEY, s VARCHAR(10), t TEXT, j JSON, UNIQUE KEY us (s))",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO cv VALUES (1, 'a', 'a', NULL)")
        .await
        .unwrap();
    c.query_drop("ALTER TABLE cv CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_bin")
        .await
        .unwrap();
    let rows: Vec<(String, Option<String>)> = c
        .query(
            "SELECT COLUMN_NAME, COLLATION_NAME FROM information_schema.COLUMNS \
             WHERE TABLE_NAME = 'cv' ORDER BY ORDINAL_POSITION",
        )
        .await
        .unwrap();
    let bin = Some("utf8mb4_bin".to_string());
    assert_eq!(
        rows,
        vec![
            ("id".into(), None),
            ("s".into(), bin.clone()),
            ("t".into(), bin.clone()),
            ("j".into(), None)
        ]
    );
    c.query_drop("INSERT INTO cv VALUES (2, 'A', 'A', NULL)")
        .await
        .unwrap();

    // Back to case-insensitive: 'a' and 'A' collide in `us`.
    for sql in [
        "ALTER TABLE cv CONVERT TO CHARACTER SET utf8mb4",
        "ALTER TABLE cv MODIFY s VARCHAR(10) COLLATE utf8mb4_0900_ai_ci",
    ] {
        match c.query_drop(sql).await.unwrap_err() {
            mysql_async::Error::Server(e) => {
                assert_eq!(e.code, 1062, "{sql}");
                assert!(
                    e.message.contains("Duplicate entry 'A' for key 'cv.us'"),
                    "{}",
                    e.message
                );
            }
            other => panic!("{sql}: expected 1062, got {other:?}"),
        }
        // Both rows are still found by their value.
        let ids: Vec<i64> = c
            .query("SELECT id FROM cv WHERE s = 'a' OR s = 'A' ORDER BY id")
            .await
            .unwrap();
        assert_eq!(ids, vec![1, 2], "{sql}");
    }
    // Without the collision it goes through.
    c.query_drop("DELETE FROM cv WHERE id = 2").await.unwrap();
    c.query_drop("ALTER TABLE cv CONVERT TO CHARACTER SET utf8mb4")
        .await
        .unwrap();
    let found: i64 = c
        .query_first("SELECT id FROM cv WHERE s = 'A'")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found, 1);
}

/// A duplicate key is MySQL 8.4's 1062 text, word for word (every message
/// below taken from it): the value and the key, named after its table.
/// INSERTs said `key 'PRIMARY'` whichever key was hit, UPDATEs `a unique
/// key`, and each had a `duplicate entry: ` of ours in front; code that reads
/// which key -- which field was taken -- from the message found the wrong one.
#[tokio::test]
async fn duplicate_keys_are_named_as_mysql_names_them() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE users (id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY, \
         email VARCHAR(100) NOT NULL, team INT, num INT, \
         UNIQUE KEY users_email_unique (email), UNIQUE KEY team_num (team, num))",
        "INSERT INTO users (id, email, team, num) VALUES (1, 'a@x', 1, 1), (2, 'b@x', 1, 2)",
        "CREATE TABLE nopk (a INT, b VARCHAR(10), UNIQUE KEY ub (b))",
        "INSERT INTO nopk VALUES (1, 'x')",
        "CREATE TABLE ck (a INT, b INT, PRIMARY KEY (a, b))",
        "INSERT INTO ck VALUES (1, 2)",
        "CREATE TABLE np (id INT NOT NULL, u INT)",
        "INSERT INTO np VALUES (1, 1), (2, 1), (1, 3)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let long = "l".repeat(90);
    let cases: Vec<(String, String)> = vec![
        (
            "INSERT INTO users (id, email) VALUES (1, 'z@x')".into(),
            "Duplicate entry '1' for key 'users.PRIMARY'".into(),
        ),
        (
            "INSERT INTO users (email) VALUES ('a@x')".into(),
            "Duplicate entry 'a@x' for key 'users.users_email_unique'".into(),
        ),
        (
            "INSERT INTO users (email, team, num) VALUES ('c@x', 1, 2)".into(),
            "Duplicate entry '1-2' for key 'users.team_num'".into(),
        ),
        (
            "INSERT INTO users (email) VALUES ('d@x'), ('d@x')".into(),
            "Duplicate entry 'd@x' for key 'users.users_email_unique'".into(),
        ),
        // The value as the row gives it, not as the collation folds it.
        (
            "INSERT INTO users (email) VALUES ('A@X')".into(),
            "Duplicate entry 'A@X' for key 'users.users_email_unique'".into(),
        ),
        (
            "INSERT INTO users (email) SELECT email FROM users WHERE id = 1".into(),
            "Duplicate entry 'a@x' for key 'users.users_email_unique'".into(),
        ),
        (
            "UPDATE users SET email = 'a@x' WHERE id = 2".into(),
            "Duplicate entry 'a@x' for key 'users.users_email_unique'".into(),
        ),
        (
            "UPDATE users SET id = 1 WHERE id = 2".into(),
            "Duplicate entry '1' for key 'users.PRIMARY'".into(),
        ),
        (
            "UPDATE users SET num = 1 WHERE id = 2".into(),
            "Duplicate entry '1-1' for key 'users.team_num'".into(),
        ),
        (
            "INSERT INTO nopk VALUES (2, 'x')".into(),
            "Duplicate entry 'x' for key 'nopk.ub'".into(),
        ),
        (
            "INSERT INTO ck VALUES (1, 2)".into(),
            "Duplicate entry '1-2' for key 'ck.PRIMARY'".into(),
        ),
        (
            "ALTER TABLE np ADD PRIMARY KEY (id)".into(),
            "Duplicate entry '1' for key 'np.PRIMARY'".into(),
        ),
        (
            "CREATE UNIQUE INDEX nu ON np (u)".into(),
            "Duplicate entry '1' for key 'np.nu'".into(),
        ),
        (
            "ALTER TABLE users ADD COLUMN email INT".into(),
            "Duplicate column name 'email'".into(),
        ),
    ];
    let check = |sql: &str, want: &str, got: mysql_async::Error| match got {
        mysql_async::Error::Server(e) => {
            assert_eq!(e.message, want, "{sql}");
            let code = if want.starts_with("Duplicate column") {
                1060
            } else {
                1062
            };
            assert_eq!(e.code, code, "{sql}");
        }
        other => panic!("{sql}: expected a server error, got {other:?}"),
    };
    for (sql, want) in &cases {
        check(sql, want, c.query_drop(sql.as_str()).await.unwrap_err());
    }
    // In a transaction (another path), and over the binary protocol.
    c.query_drop("BEGIN").await.unwrap();
    let err = c
        .query_drop("INSERT INTO users (id, email) VALUES (1, 'q@x')")
        .await
        .unwrap_err();
    check(
        "in a transaction",
        "Duplicate entry '1' for key 'users.PRIMARY'",
        err,
    );
    let err = c
        .exec_drop("INSERT INTO users (email) VALUES (?)", ("b@x",))
        .await
        .unwrap_err();
    check(
        "prepared, in a transaction",
        "Duplicate entry 'b@x' for key 'users.users_email_unique'",
        err,
    );
    c.query_drop("ROLLBACK").await.unwrap();
    // A long value is cut to 64 characters, as MySQL's `%-.64s` cuts it.
    c.exec_drop("INSERT INTO users (email) VALUES (?)", (&long,))
        .await
        .unwrap();
    let err = c
        .exec_drop("INSERT INTO users (email) VALUES (?)", (&long,))
        .await
        .unwrap_err();
    let want = format!(
        "Duplicate entry '{}' for key 'users.users_email_unique'",
        &long[..64]
    );
    check("long value", &want, err);
}

/// Text in a JSON string that is not ASCII survives the JSON functions. The
/// parser copied a string one byte at a time and dropped each byte of a
/// multi-byte character: `JSON_EXTRACT` of "Blåbær" gave "Blbr", and
/// `JSON_SET` wrote the document back without them, losing them for good.
#[tokio::test]
async fn json_functions_keep_text_that_is_not_ascii() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE jn (id INT PRIMARY KEY, j JSON)")
        .await
        .unwrap();
    c.query_drop(
        r#"INSERT INTO jn VALUES (1, '{"navn": "Blåbær", "ø": "Ærlig talt", "e": "😀"}')"#,
    )
    .await
    .unwrap();
    let row: (String, String, i64, String) = c
        .query_first(
            "SELECT JSON_EXTRACT(j, '$.navn'), j->>'$.ø', \
             JSON_CONTAINS(JSON_KEYS(j), '\"ø\"'), j->>'$.e' FROM jn",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row,
        (
            "\"Blåbær\"".to_string(),
            "Ærlig talt".to_string(),
            1,
            "😀".to_string()
        )
    );
    // Written back through a JSON function, the text is all still there.
    c.query_drop("UPDATE jn SET j = JSON_SET(j, '$.n', 1) WHERE id = 1")
        .await
        .unwrap();
    let (navn, o): (String, String) = c
        .query_first("SELECT j->>'$.navn', j->>'$.ø' FROM jn")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((navn.as_str(), o.as_str()), ("Blåbær", "Ærlig talt"));
    let found: i64 = c
        .query_first(r#"SELECT COUNT(*) FROM jn WHERE JSON_CONTAINS(j, '"Blåbær"', '$.navn')"#)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found, 1);
}

/// A JSON column stores and returns MySQL's normal form (checked against
/// MySQL 8.4): keys sorted shorter first, the last of a duplicated key kept,
/// `", "` and `": "` between members, numbers read from text as integers or
/// doubles, a DECIMAL from a JSON function with its scale.
#[tokio::test]
async fn json_columns_store_mysqls_normal_form() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE jc (id INT PRIMARY KEY, j JSON, d DECIMAL(6,2))")
        .await
        .unwrap();
    c.query_drop(
        r#"INSERT INTO jc VALUES
           (1, '{"bb":1,"a":2,"c":3,"aa":4,"a":5}', NULL),
           (2, ' [1.0, 1.50, 1e2, -0, 18446744073709551615, "\/é"] ', NULL),
           (3, JSON_OBJECT('b', 2.50, 'a', 1), 1.50),
           (4, '{"n": 1}', 2.00)"#,
    )
    .await
    .unwrap();
    c.query_drop("UPDATE jc SET j = JSON_SET(j, '$.n', d) WHERE id = 4")
        .await
        .unwrap();
    // A prepared statement's parameter is JSON text, as a literal is.
    c.exec_drop(
        "INSERT INTO jc VALUES (5, ?, NULL)",
        (r#"{"z": 1E1, "y": [ ]}"#,),
    )
    .await
    .unwrap();
    let rows: Vec<(i64, String)> = c.query("SELECT id, j FROM jc ORDER BY id").await.unwrap();
    assert_eq!(
        rows,
        vec![
            (1, r#"{"a": 5, "c": 3, "aa": 4, "bb": 1}"#.to_string()),
            (
                2,
                r#"[1.0, 1.5, 100.0, 0, 18446744073709551615, "/é"]"#.to_string()
            ),
            (3, r#"{"a": 1, "b": 2.50}"#.to_string()),
            (4, r#"{"n": 2.00}"#.to_string()),
            (5, r#"{"y": [], "z": 10.0}"#.to_string()),
        ]
    );
    // Functions over JSON text read it as MySQL does; numbers compare by value.
    let row: (String, String, String, i64, i64) = c
        .query_first(
            r#"SELECT JSON_EXTRACT('{"b":1,"a":2.50}', '$'), JSON_KEYS('{"bb":1,"a":2}'),
                      JSON_ARRAY(d), JSON_CONTAINS(j, '{"a": 1.0}'), JSON_CONTAINS('[1.0, 2]', '1')
               FROM jc WHERE id = 3"#,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row,
        (
            r#"{"a": 2.5, "b": 1}"#.to_string(),
            r#"["a", "bb"]"#.to_string(),
            "[1.50]".to_string(),
            1,
            1
        )
    );
}

/// The JSON functions ElyraSQL lacked, over columns, as aggregates and as a
/// window function. Every expected value is MySQL 8.4's.
#[tokio::test]
async fn json_arrow_operators_bind_like_mysql() {
    // `->` and `->>` bind more tightly than any operator, as in MySQL. They
    // used to bind below `=` and `+`: `a->'$.n' = 1` was `a -> ('$.n' = 1)`
    // and failed with 1366. Measured on MySQL 8.4; rows as `a,b;c,d`.
    let cases: &[(&str, &str)] = &[
        ("SELECT a->'$.n' = 1 FROM j WHERE id = 1", "1"),
        ("SELECT a->'$.f' = 1.5 FROM j WHERE id = 1", "1"),
        ("SELECT a->'$.n' + 1 FROM j WHERE id = 1", "2"),
        ("SELECT a->'$.n' * 3 - 1 FROM j WHERE id = 1", "2"),
        ("SELECT a->'$.n' BETWEEN 0 AND 2 FROM j WHERE id = 1", "1"),
        ("SELECT a->'$.n' = 1 AND id = 1 FROM j WHERE id = 1", "1"),
        ("SELECT 0 < a->'$.n' FROM j WHERE id = 1", "1"),
        ("SELECT id FROM j WHERE a->'$.n' = 1 ORDER BY id", "1"),
        ("SELECT id FROM j WHERE a->'$.n' > 0 ORDER BY id", "1;2"),
        (
            "SELECT id FROM j WHERE a->'$.n' IN (1, 2) ORDER BY id",
            "1;2",
        ),
        ("SELECT id FROM j WHERE a->>'$.s' = 'abc' ORDER BY id", "1"),
        (
            "SELECT id FROM j WHERE a->>'$.s' LIKE 'ab%' ORDER BY id",
            "1",
        ),
        (
            "SELECT id FROM j WHERE a->>'$.s' = 'abc' OR a->'$.n' = 2 ORDER BY id",
            "1;2",
        ),
        ("SELECT a->>'$.s' = b->>'$.s' FROM j WHERE id = 1", "1"),
        ("SELECT CONCAT(a->>'$.s', '!') FROM j WHERE id = 1", "abc!"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE j (id INT PRIMARY KEY, a JSON, b JSON)",
        r#"INSERT INTO j VALUES (1, '{"n": 1, "f": 1.5, "s": "abc"}', '{"s": "abc"}'), (2, '{"n": 2, "s": "x"}', '{}')"#,
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(got, *want, "{sql}");
    }
}

#[tokio::test]
async fn json_compares_as_mysql() {
    // Two JSON values compare by value and type, and JSON against a non-JSON
    // value in a comparison operator with that value converted to JSON. They
    // compared as text. Generated from MySQL 8.4's answers; rows as `a,b;c,d`.
    let cases: &[(&str, &str)] = &[
        ("SELECT id FROM jc WHERE a = b ORDER BY id", "1;2;3;4;5;8"),
        ("SELECT id FROM jc WHERE a <> b ORDER BY id", "6;7;9;10"),
        ("SELECT id FROM jc WHERE a < b ORDER BY id", "9"),
        ("SELECT id FROM jc WHERE a > b ORDER BY id", "6;7;10"),
        ("SELECT id FROM jc WHERE a <=> b ORDER BY id", "1;2;3;4;5;8"),
        ("SELECT id FROM jc ORDER BY a, id", "8;1;2;7;4;10;3;9;5;6"),
        (
            "SELECT id FROM jc ORDER BY b DESC, id",
            "9;5;3;4;10;2;1;6;7;8",
        ),
        (
            "SELECT MAX(a), MIN(a), MAX(b), MIN(b) FROM jc",
            "true,null,[3, 1, 2],null",
        ),
        ("SELECT COUNT(DISTINCT b) FROM jc", "8"),
        (
            "SELECT COUNT(*) FROM jc GROUP BY b ORDER BY COUNT(*) DESC, MIN(id) LIMIT 1",
            "3",
        ),
        ("SELECT id FROM jc WHERE a = 'abc' ORDER BY id", "4"),
        ("SELECT id FROM jc WHERE a = '\"abc\"' ORDER BY id", ""),
        ("SELECT id FROM jc WHERE a = s ORDER BY id", "4"),
        ("SELECT id FROM jc WHERE a = 1 ORDER BY id", "1"),
        ("SELECT id FROM jc WHERE a = TRUE ORDER BY id", "6"),
        ("SELECT id FROM jc WHERE b = flag ORDER BY id", "1;6"),
        (
            "SELECT id FROM jc WHERE a IN ('abc', 'b') ORDER BY id",
            "4;10",
        ),
        (
            "SELECT id FROM jc WHERE a NOT IN ('abc', 'b') ORDER BY id",
            "1;2;3;5;6;7;8;9",
        ),
        ("SELECT id FROM jc WHERE a->'$.s' = 'abc'", "9"),
        ("SELECT id FROM jc WHERE a->'$.s' = 'ABC'", ""),
        ("SELECT id FROM jc WHERE a->'$.t' = TRUE", "9"),
        ("SELECT id FROM jc WHERE a->'$.f' = 1.5", "9"),
        (
            "SELECT id FROM jc WHERE a->'$.z' IS NULL",
            "1;2;3;4;5;6;7;8;10",
        ),
        (
            "SELECT id FROM jc WHERE JSON_EXTRACT(a, '$.s') = 'abc'",
            "9",
        ),
        ("SELECT CAST('1' AS JSON) = CAST('1.0' AS JSON)", "1"),
        ("SELECT CAST('\"B\"' AS JSON) < CAST('\"a\"' AS JSON)", "1"),
        ("SELECT CAST('{}' AS JSON) < CAST('[]' AS JSON)", "1"),
        (
            "SELECT CAST('[1,2]' AS JSON) < CAST('[1,2,0]' AS JSON)",
            "1",
        ),
        (
            "SELECT CAST('9007199254740993' AS JSON) = 9007199254740992",
            "0",
        ),
        (
            "SELECT CAST('\"2024-01-02\"' AS JSON) < CAST('2024-01-02' AS DATE)",
            "1",
        ),
        (
            "SELECT NULLIF(CAST('1' AS JSON), CAST('1.0' AS JSON))",
            "NULL",
        ),
        (
            "SELECT NOT CAST('true' AS JSON), NOT CAST('0' AS JSON)",
            "0,1",
        ),
        (
            "SELECT CAST('true' AS JSON) + 0, CAST('\"12\"' AS JSON) + 0",
            "1,12",
        ),
        ("SELECT IF(CAST('true' AS JSON), 'y', 'n')", "y"),
        ("SELECT CAST('\"b\"' AS JSON) BETWEEN 'a' AND 'c'", "0"),
        (
            "SELECT CASE CAST('\"a\"' AS JSON) WHEN 'a' THEN 'yes' ELSE 'no' END",
            "no",
        ),
        (
            "SELECT GREATEST(CAST('\"a\"' AS JSON), CAST('1' AS JSON))",
            "1",
        ),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE jc (id INT PRIMARY KEY, a JSON, b JSON, flag BOOLEAN, s VARCHAR(10))",
        r#"INSERT INTO jc VALUES (1,'1','1.0',TRUE,'abc'),(2,'1.50','1.5',FALSE,'abc'),(3,'{"x":1,"y":2}','{"y":2,"x":1.0}',TRUE,'abc'),(4,'"abc"','"abc"',FALSE,'abc'),(5,'[1,2]','[1,2.0]',TRUE,'ABC'),(6,'true','1',TRUE,'abc'),(7,'"1"','1',FALSE,'abc'),(8,'null','null',FALSE,'abc'),(9,'{"n":1,"s":"abc","f":1.5,"t":true,"z":null}','[3,1,2]',TRUE,'abc'),(10,'"b"','"a"',FALSE,'abc')"#,
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::NULL => "NULL".to_string(),
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(got, *want, "{sql}");
    }
}

#[tokio::test]
async fn json_unquote_results_compare_as_utf8mb4_bin() {
    // `->>`, `JSON_UNQUOTE` and `JSON_TYPE` give `utf8mb4_bin` text, as in
    // MySQL: case- and accent-sensitive in comparisons, LIKE, IN, BETWEEN,
    // ORDER BY, GROUP BY, DISTINCT and MIN/MAX, unless a column's collation or
    // an explicit COLLATE decides. They compared case-insensitively.
    // Generated from MySQL 8.4's answers; rows as `a,b;c,d`.
    let cases: &[(&str, &str)] = &[
        ("SELECT id FROM ju WHERE doc->>'$.s' = 'abc' ORDER BY id", "1"),
        ("SELECT id FROM ju WHERE doc->>'$.s' = 'ABC' ORDER BY id", "2"),
        ("SELECT id FROM ju WHERE JSON_UNQUOTE(JSON_EXTRACT(doc, '$.s')) = 'abc' ORDER BY id", "1"),
        ("SELECT id FROM ju WHERE JSON_UNQUOTE(JSON_EXTRACT(doc, '$.\"s\"')) = 'Abc' ORDER BY id", "3"),
        ("SELECT id FROM ju WHERE doc->>'$.s' LIKE 'a%' ORDER BY id", "1;6"),
        ("SELECT id FROM ju WHERE doc->>'$.s' LIKE 'A%' ORDER BY id", "2;3"),
        ("SELECT id FROM ju WHERE doc->>'$.s' IN ('abc', 'b') ORDER BY id", "1;4"),
        ("SELECT id FROM ju WHERE doc->>'$.s' <> 'abc' ORDER BY id", "2;3;4;5;6"),
        ("SELECT id FROM ju WHERE doc->>'$.s' > 'b' ORDER BY id", "5"),
        ("SELECT id FROM ju WHERE doc->>'$.s' BETWEEN 'a' AND 'b' ORDER BY id", "1;4;6"),
        ("SELECT id FROM ju WHERE doc->>'$.s' = 'cafe' ORDER BY id", ""),
        ("SELECT id FROM ju ORDER BY doc->>'$.s', id", "2;3;6;1;4;5"),
        ("SELECT id FROM ju ORDER BY JSON_UNQUOTE(JSON_EXTRACT(doc, '$.s')) DESC, id", "5;4;1;6;3;2"),
        ("SELECT doc->>'$.s' AS s, COUNT(*) FROM ju GROUP BY s ORDER BY s", "ABC,1;Abc,1;a,1;abc,1;b,1;café,1"),
        ("SELECT COUNT(DISTINCT doc->>'$.s') FROM ju", "6"),
        ("SELECT MAX(doc->>'$.s'), MIN(doc->>'$.s') FROM ju", "café,ABC"),
        ("SELECT id FROM ju WHERE doc->>'$.s' = name ORDER BY id", "1;2;4;5;6"),
        ("SELECT id FROM ju WHERE doc->>'$.s' = nb ORDER BY id", "1;2;4;6"),
        ("SELECT id FROM ju WHERE doc->>'$.s' = 'ABC' COLLATE utf8mb4_0900_ai_ci ORDER BY id", "1;2;3"),
        ("SELECT id FROM ju WHERE doc->>'$.s' COLLATE utf8mb4_0900_ai_ci = 'ABC' ORDER BY id", "1;2;3"),
        ("SELECT id FROM ju WHERE LOWER(doc->>'$.s') = 'abc' ORDER BY id", "1;2;3"),
        ("SELECT id FROM ju WHERE CONCAT(doc->>'$.s', '') = 'ABC' ORDER BY id", "2"),
        ("SELECT id FROM ju WHERE doc->>'$.n' = '1' ORDER BY id", "1"),
        ("SELECT id FROM ju WHERE doc->>'$.n' = 1 ORDER BY id", "1"),
        ("SELECT id FROM ju WHERE doc->>'$.n' > 3 ORDER BY id", "4;5;6"),
        ("SELECT JSON_UNQUOTE('\"abc\"') = 'ABC'", "0"),
        ("SELECT JSON_TYPE(doc) = 'object' FROM ju WHERE id = 1", "0"),
        ("SELECT id FROM ju WHERE JSON_UNQUOTE(doc->'$.s') = 'ABC' ORDER BY id", "2"),
        ("SELECT id FROM ju WHERE STRCMP(doc->>'$.s', 'ABC') = 0 ORDER BY id", "2"),
        ("SELECT id FROM ju WHERE doc->>'$.s' REGEXP '^a' ORDER BY id", "1;6"),
        ("SELECT REPLACE(doc->>'$.s', 'A', 'z') FROM ju WHERE id = 3", "zbc"),
        ("SELECT id FROM ju WHERE doc->>'$.s' = UPPER('abc') ORDER BY id", "2"),
        ("SELECT DISTINCT doc->>'$.s' FROM ju ORDER BY 1", "ABC;Abc;a;abc;b;café"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE ju (id INT PRIMARY KEY, doc JSON, name VARCHAR(20), nb VARCHAR(20) COLLATE utf8mb4_bin)",
        r#"INSERT INTO ju VALUES (1,'{"s":"abc","n":1}','ABC','abc'),(2,'{"s":"ABC","n":2}','abc','ABC'),(3,'{"s":"Abc","n":3}','x','x'),(4,'{"s":"b","n":4}','B','b'),(5,'{"s":"café","n":5}','cafe','cafe'),(6,'{"s":"a","n":6}','a','a')"#,
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::NULL => "NULL".to_string(),
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(got, *want, "{sql}");
    }
    // Laravel's `where('doc->s', $value)`, as a binary-protocol prepared
    // statement.
    for (value, want) in [("abc", vec![1i64]), ("ABC", vec![2]), ("cafe", vec![])] {
        let got: Vec<i64> = c
            .exec(
                "select id from ju where json_unquote(json_extract(`doc`, '$.\"s\"')) = ? order by id",
                (value,),
            )
            .await
            .unwrap();
        assert_eq!(got, want, "{value}");
    }
}

#[tokio::test]
async fn member_of_and_json_value_match_mysql() {
    // MySQL 8's `v MEMBER OF (doc)` and `JSON_VALUE(doc, path [RETURNING type]
    // [... ON EMPTY] [... ON ERROR])`, which did not parse. Generated from
    // MySQL 8.4's answers; rows as `a,b;c,d`.
    let cases: &[(&str, &str)] = &[
        ("SELECT 3 MEMBER OF('[1,2,3]'), 4 MEMBER OF('[1,2,3]')", "1,0"),
        ("SELECT 'a' MEMBER OF('[\"a\",\"b\"]'), 'A' MEMBER OF('[\"a\",\"b\"]')", "1,0"),
        ("SELECT '[1]' MEMBER OF('[[1],2]'), CAST('[1]' AS JSON) MEMBER OF('[[1],2]'), JSON_ARRAY(1) MEMBER OF('[[1],2]')", "0,1,1"),
        ("SELECT 1 MEMBER OF('1'), 1 MEMBER OF('[1.0]'), 1.0 MEMBER OF('[1]'), '1' MEMBER OF('[1]')", "1,1,1,0"),
        ("SELECT NULL MEMBER OF('[1]'), 1 MEMBER OF(NULL)", "NULL,NULL"),
        ("SELECT TRUE MEMBER OF('[true]'), 1 MEMBER OF('[true]'), 1 MEMBER OF('{\"a\":1}')", "1,0,0"),
        ("SELECT 1 + 1 MEMBER OF('[1,2]'), 1 = 1 MEMBER OF('[1,2]'), NOT 1 MEMBER OF('[1,2]'), 1 member of ('[1]')", "1,1,0,1"),
        ("SELECT id FROM mv WHERE 3 MEMBER OF(tags) ORDER BY id", "1;4"),
        ("SELECT id FROM mv WHERE 'a' MEMBER OF(tags) ORDER BY id", "1"),
        ("SELECT id FROM mv WHERE n MEMBER OF(tags) ORDER BY id", "1;2"),
        ("SELECT id FROM mv WHERE 'a' MEMBER OF(doc->'$.tags') ORDER BY id", "1"),
        ("SELECT id FROM mv WHERE NOT 'a' MEMBER OF(tags) ORDER BY id", "2;3;4"),
        ("SELECT id, flag MEMBER OF('[1]'), flag MEMBER OF('[true]') FROM mv ORDER BY id", "1,1,0;2,0,0;3,NULL,NULL;4,1,0;5,0,0"),
        ("SELECT COUNT(*) FROM mv WHERE 'c' MEMBER OF(tags)", "1"),
        ("SELECT JSON_VALUE('{\"a\":1}', '$.a'), JSON_VALUE('{\"a\":\"x\"}', '$.a'), JSON_VALUE('{\"a\":[1]}', '$.a'), JSON_VALUE('{\"a\":{\"b\":1}}', '$.a')", "1,x,[1],{\"b\": 1}"),
        ("SELECT JSON_VALUE('{\"a\":null}', '$.a'), JSON_VALUE('{\"a\":1}', '$.b'), JSON_VALUE('{\"a\":true}', '$.a'), JSON_VALUE('{\"a\":1.50}', '$.a')", "NULL,NULL,true,1.5"),
        ("SELECT JSON_VALUE('{\"a\":\"12\"}', '$.a' RETURNING SIGNED), JSON_VALUE('{\"a\":\"12x\"}', '$.a' RETURNING SIGNED), JSON_VALUE('{\"a\":12.6}', '$.a' RETURNING SIGNED), JSON_VALUE('{\"a\":2.5}', '$.a' RETURNING SIGNED)", "12,NULL,13,2"),
        ("SELECT JSON_VALUE('{\"a\":-1}', '$.a' RETURNING UNSIGNED), JSON_VALUE('{\"a\":18446744073709551615}', '$.a' RETURNING UNSIGNED), JSON_VALUE('{\"a\":\" 12\"}', '$.a' RETURNING SIGNED), JSON_VALUE('{\"a\":\"12 \"}', '$.a' RETURNING SIGNED)", "NULL,18446744073709551615,12,NULL"),
        ("SELECT JSON_VALUE('{\"a\":12.678}', '$.a' RETURNING DECIMAL(5,2)), JSON_VALUE('{\"a\":12.678}', '$.a' RETURNING DECIMAL(3,2)), JSON_VALUE('{\"a\":\"5.5\"}', '$.a' RETURNING DECIMAL), JSON_VALUE('{\"a\":\"1e1\"}', '$.a' RETURNING DECIMAL(3,1))", "12.68,NULL,6,10.0"),
        ("SELECT JSON_VALUE('{\"a\":\"2020-01-02\"}', '$.a' RETURNING DATE), JSON_VALUE('{\"a\":\"2020-02-30\"}', '$.a' RETURNING DATE), JSON_VALUE('{\"a\":\"20200102\"}', '$.a' RETURNING DATE), JSON_VALUE('{\"a\":20200102}', '$.a' RETURNING DATE)", "2020-01-02,NULL,2020-01-02,NULL"),
        ("SELECT JSON_VALUE('{\"a\":\"2020-01-02 03:04:05.5\"}', '$.a' RETURNING DATETIME), JSON_VALUE('{\"a\":\"2020-01-02\"}', '$.a' RETURNING DATETIME), JSON_VALUE('{\"a\":\"2020-01-02T03:04:05\"}', '$.a' RETURNING DATETIME)", "2020-01-02 03:04:05,NULL,NULL"),
        ("SELECT JSON_VALUE('{\"a\":\"abcdef\"}', '$.a' RETURNING CHAR(3)), JSON_VALUE('{\"a\":\"ü\"}', '$.a' RETURNING CHAR(1)), JSON_VALUE('{\"a\":\"xy\"}', '$.a' RETURNING CHAR)", "NULL,ü,xy"),
        ("SELECT JSON_VALUE('{\"a\":[1]}', '$.a' RETURNING JSON), JSON_VALUE('{\"a\":\"x\"}', '$.a' RETURNING JSON), JSON_VALUE('{\"a\":true}', '$.a' RETURNING SIGNED)", "[1],\"x\",1"),
        ("SELECT JSON_VALUE('{\"a\":1}', '$.b' DEFAULT 'd' ON EMPTY), JSON_VALUE('{\"a\":1}', '$.b' NULL ON EMPTY), JSON_VALUE('{\"a\":1}', '$.b' DEFAULT -1 ON EMPTY)", "d,NULL,-1"),
        ("SELECT JSON_VALUE('{\"a\":\"x\"}', '$.a' RETURNING SIGNED DEFAULT 5 ON ERROR), JSON_VALUE('{\"a\":1}', '$.b' RETURNING SIGNED DEFAULT 7 ON EMPTY DEFAULT 8 ON ERROR), JSON_VALUE('nope', '$.a' DEFAULT 'x' ON ERROR), JSON_VALUE('nope', '$.a')", "5,7,x,NULL"),
        ("SELECT JSON_VALUE('{\"a\":\"x\"}', '$.a') = 'X', JSON_VALUE('{\"a\":\"ABC\"}', '$.a') LIKE 'abc', json_value('[1,2]', '$[1]'), JSON_VALUE('{\"a b\":1}', '$.\"a b\"')", "0,0,2,1"),
        ("SELECT JSON_VALUE('{\"a\":\"x\"}', '$.a' RETURNING CHAR(10) CHARACTER SET utf8mb4), JSON_VALUE('{\"a\":\"5\"}', '$.a' RETURNING SIGNED INTEGER), JSON_VALUE('{\"a\":\"2012\"}', '$.a' RETURNING YEAR)", "x,5,2012"),
        ("SELECT id, JSON_VALUE(doc, '$.name') FROM mv ORDER BY id", "1,abc;2,ABC;3,Abd;4,NULL;5,NULL"),
        ("SELECT id FROM mv WHERE JSON_VALUE(doc, '$.name') = 'abc'", "1"),
        ("SELECT JSON_VALUE(doc, '$.name') AS nm, COUNT(*) FROM mv GROUP BY nm ORDER BY nm", "NULL,2;ABC,1;Abd,1;abc,1"),
        ("SELECT id, JSON_VALUE(doc, '$.age' RETURNING SIGNED), JSON_VALUE(doc, '$.age' RETURNING DECIMAL(5,1)) FROM mv ORDER BY id", "1,30,30.0;2,41,41.0;3,6,5.5;4,NULL,NULL;5,NULL,NULL"),
        ("SELECT SUM(JSON_VALUE(doc, '$.price' RETURNING DECIMAL(6,2))) FROM mv", "19.75"),
        ("SELECT id, JSON_VALUE(doc, '$.when' RETURNING DATE), JSON_VALUE(doc, '$.when' RETURNING DATETIME) FROM mv ORDER BY id", "1,2024-01-02,NULL;2,2023-12-31,2023-12-31 10:00:00;3,NULL,NULL;4,NULL,NULL;5,NULL,NULL"),
        ("SELECT id FROM mv WHERE JSON_VALUE(doc, '$.age' RETURNING SIGNED) > 10 ORDER BY id", "1;2"),
        ("SELECT id, JSON_VALUE(doc, '$.age' RETURNING SIGNED DEFAULT -1 ON EMPTY DEFAULT -2 ON ERROR) FROM mv ORDER BY id", "1,30;2,41;3,6;4,-1;5,NULL"),
        ("SELECT id, JSON_VALUE(doc, '$.tags'), JSON_VALUE(doc, '$.tags' RETURNING JSON) FROM mv ORDER BY id", "1,[\"a\", \"b\"],[\"a\", \"b\"];2,[\"c\"],[\"c\"];3,NULL,NULL;4,NULL,NULL;5,NULL,NULL"),
        ("SELECT id, JSON_VALUE(txt, '$[0]') FROM mv WHERE id < 5 ORDER BY id", "1,1;2,x;3,NULL;4,{\"a\": 1}"),
        ("SELECT JSON_EXTRACT('{\"a\":1}', '$[0]'), JSON_EXTRACT('5', '$[0]'), JSON_EXTRACT('5', '$[1]'), JSON_EXTRACT('{\"a\":{\"b\":2}}', '$.a[0].b'), JSON_LENGTH('{\"a\":1}', '$[0]')", "{\"a\": 1},5,NULL,2,1"),
    ];
    let errors: &[(&str, u16)] = &[
        ("SELECT 1 MEMBER OF('[1')", 3141),
        ("SELECT 1 MEMBER OF(2)", 3146),
        ("SELECT JSON_VALUE('{\"a\":1}', '$.b' ERROR ON EMPTY)", 3966),
        ("SELECT JSON_VALUE('nope', '$.a' ERROR ON ERROR)", 3141),
        ("SELECT JSON_VALUE('{\"a\":\"x\"}', '$.a' RETURNING SIGNED ERROR ON ERROR)", 1690),
        ("SELECT JSON_VALUE('{\"a\":\"abcdef\"}', '$.a' RETURNING CHAR(3) ERROR ON ERROR)", 1690),
        ("SELECT JSON_VALUE('{\"a\":1}', '$.a' RETURNING SIGNED DEFAULT 'q' ON ERROR)", 1292),
        ("SELECT JSON_VALUE('{\"a\":\"x\"}', '$.a' RETURNING SIGNED DEFAULT 7.6 ON ERROR)", 1292),
        ("SELECT JSON_VALUE('{\"a\":1}', '$.a' RETURNING CHAR(1) DEFAULT 'qq' ON EMPTY)", 1690),
        ("SELECT JSON_VALUE('{\"a\":\"x\"}', '$.a' RETURNING DECIMAL(4,1) DEFAULT 1.25 ON ERROR)", 1690),
        ("SELECT JSON_VALUE('{\"a\":\"x\"}', '$.a' RETURNING JSON DEFAULT 'q' ON ERROR)", 3141),
        ("SELECT JSON_VALUE(1, '$')", 3146),
        ("SELECT JSON_VALUE('{\"a\":1}', 'nope')", 3143),
        ("SELECT JSON_VALUE('{\"a\":1}', NULL)", 1064),
        ("SELECT JSON_VALUE('{\"a\":1}', '$.b' DEFAULT NULL ON EMPTY)", 1064),
        ("SELECT JSON_VALUE('{\"a\":1}', '$.b' DEFAULT 8 ON ERROR DEFAULT 7 ON EMPTY)", 1064),
        ("SELECT JSON_VALUE('{\"a\":\"x\"}', '$.a' RETURNING VARCHAR(5))", 1064),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE mv (id INT PRIMARY KEY, doc JSON, tags JSON, txt VARCHAR(100), n INT, flag BOOLEAN)",
        r#"INSERT INTO mv VALUES (1,'{"name":"abc","age":30,"price":"12.50","when":"2024-01-02","tags":["a","b"]}','["a","b",3]','[1,2]',3,TRUE),(2,'{"name":"ABC","age":"41","price":7.25,"when":"2023-12-31 10:00:00","tags":["c"]}','["c",1]','["x"]',1,FALSE),(3,'{"name":"Abd","age":5.5,"when":"bad"}','[]',NULL,2,NULL),(4,'{"other":1}','[3,"3"]','{"a":1}',NULL,TRUE),(5,NULL,NULL,'nope',5,FALSE)"#,
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::NULL => "NULL".to_string(),
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(got, *want, "{sql}");
    }
    for (sql, code) in errors {
        match c.query_drop(*sql).await {
            Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, *code, "{sql}: {e:?}"),
            other => panic!("{sql}: expected error {code}, got {other:?}"),
        }
    }
    // Binary-protocol prepared statements: a bound value in MEMBER OF, and
    // JSON_VALUE's RETURNING type as the result's column type.
    for (value, want) in [("a", vec![1i64]), ("A", vec![]), ("c", vec![2])] {
        let got: Vec<i64> = c
            .exec(
                "select id from mv where ? member of(tags) order by id",
                (value,),
            )
            .await
            .unwrap();
        assert_eq!(got, want, "{value}");
    }
    let got: Vec<(i64, Option<i64>, Option<String>)> = c
        .exec(
            "select id, json_value(doc, '$.age' returning signed), json_value(doc, '$.name') \
             from mv where id <= ? order by id",
            (3,),
        )
        .await
        .unwrap();
    assert_eq!(
        got,
        vec![
            (1, Some(30), Some("abc".into())),
            (2, Some(41), Some("ABC".into())),
            (3, Some(6), Some("Abd".into())),
        ]
    );
}

#[tokio::test]
async fn json_contains_path_matches_mysql() {
    // JSON_CONTAINS_PATH was missing (1235), so Laravel's
    // `whereJsonContainsKey` failed. Also: JSON_EXTRACT with several paths,
    // a path with a wildcard or an empty key refused with 3143 (it was read
    // as a member named `*`, or gave NULL), and 1582 for a built-in called
    // with the wrong number of arguments. Generated from MySQL 8.4's answers;
    // rows as `a,b;c,d`.
    let cases: &[(&str, &str)] = &[
        ("SELECT JSON_CONTAINS_PATH('{\"a\":1,\"b\":{\"c\":2}}', 'one', '$.a'), JSON_CONTAINS_PATH('{\"a\":1,\"b\":{\"c\":2}}', 'one', '$.x'), JSON_CONTAINS_PATH('{\"a\":1,\"b\":{\"c\":2}}', 'one', '$.x', '$.a')", "1,0,1"),
        ("SELECT JSON_CONTAINS_PATH('{\"a\":1,\"b\":{\"c\":2}}', 'all', '$.x', '$.a'), JSON_CONTAINS_PATH('{\"a\":1,\"b\":{\"c\":2}}', 'all', '$.b.c', '$.a'), JSON_CONTAINS_PATH('{\"a\":1,\"b\":{\"c\":2}}', 'ALL', '$.b.c'), JSON_CONTAINS_PATH('{\"a\":1,\"b\":{\"c\":2}}', 'One', '$.b.d')", "0,1,1,0"),
        ("SELECT JSON_CONTAINS_PATH('{\"a\":null}', 'one', '$.a'), JSON_CONTAINS_PATH('[1,2]', 'one', '$[1]'), JSON_CONTAINS_PATH('[1,2]', 'one', '$[2]'), JSON_CONTAINS_PATH('{\"a\":1}', 'one', '$[0]'), JSON_CONTAINS_PATH('{\"a\":1}', 'one', '$')", "1,1,0,1,1"),
        ("SELECT JSON_CONTAINS_PATH(NULL, 'one', '$.a'), JSON_CONTAINS_PATH('{\"a\":1}', NULL, '$.a'), JSON_CONTAINS_PATH('{\"a\":1}', 'one', NULL)", "NULL,NULL,NULL"),
        ("SELECT JSON_CONTAINS_PATH('{\"a\":1}', 'one', '$.a', NULL), JSON_CONTAINS_PATH('{\"a\":1}', 'one', '$.x', NULL), JSON_CONTAINS_PATH('{\"a\":1}', 'all', '$.a', NULL), JSON_CONTAINS_PATH('{\"a\":1}', 'all', '$.x', NULL), JSON_CONTAINS_PATH('{\"a\":1}', 'one', '$.a', 'bad')", "1,NULL,NULL,0,1"),
        ("SELECT JSON_CONTAINS_PATH('{\"a\":[1,{\"b\":2}]}', 'one', '$.a[1].b'), JSON_CONTAINS_PATH('{\"a b\":1}', 'one', '$.\"a b\"')", "1,1"),
        ("SELECT id FROM cp WHERE IFNULL(JSON_CONTAINS_PATH(`options`, 'one', '$.\"language\"'), 0) ORDER BY id", "1;2"),
        ("SELECT id FROM cp WHERE NOT IFNULL(JSON_CONTAINS_PATH(`options`, 'one', '$.\"language\"'), 0) ORDER BY id", "3;4;5"),
        ("SELECT id FROM cp WHERE IFNULL(JSON_CONTAINS_PATH(`options`, 'one', '$.\"meta\".\"x\"'), 0) ORDER BY id", "1"),
        ("SELECT id FROM cp WHERE IFNULL(JSON_CONTAINS_PATH(`options`, 'one', '$.\"languages\"[1]'), 0) ORDER BY id", "1"),
        ("SELECT id FROM cp WHERE IFNULL(JSON_CONTAINS_PATH(`options`, 'one', '$[1].\"b\"'), 0) ORDER BY id", "5"),
        ("SELECT id, JSON_CONTAINS_PATH(options, 'all', '$.language', '$.languages') FROM cp ORDER BY id", "1,1;2,0;3,0;4,NULL;5,0"),
        ("SELECT COUNT(*) FROM cp WHERE JSON_CONTAINS_PATH(options, 'one', '$.other', '$.meta')", "2"),
        ("SELECT JSON_EXTRACT('{\"a\":1,\"b\":[2],\"c\":null}', '$.a', '$.b'), JSON_EXTRACT('{\"a\":1,\"b\":[2],\"c\":null}', '$.x', '$.y'), JSON_EXTRACT('{\"a\":1,\"b\":[2],\"c\":null}', '$.x', '$.c'), JSON_EXTRACT('{\"a\":1,\"b\":[2],\"c\":null}', '$.a', NULL)", "[1, [2]],NULL,[null],NULL"),
        ("SELECT id, JSON_EXTRACT(options, '$.language', '$.other') FROM cp ORDER BY id", "1,[\"en\"];2,[null];3,[1];4,NULL;5,NULL"),
    ];
    let errors: &[(&str, u16)] = &[
        ("SELECT JSON_CONTAINS_PATH('{\"a\":1}', 'any', '$.a')", 3154),
        ("SELECT JSON_CONTAINS_PATH('{\"a\":1}', 'one', 'a')", 3143),
        ("SELECT JSON_CONTAINS_PATH('nope', 'one', '$.a')", 3141),
        ("SELECT JSON_CONTAINS_PATH(1, 'one', '$.a')", 3146),
        ("SELECT JSON_CONTAINS_PATH('{\"a\":1}', 'one')", 1582),
        ("SELECT JSON_CONTAINS_PATH('{\"a\":1}', 1, '$.a')", 3154),
        ("SELECT JSON_EXTRACT('{\"a\":1}')", 1582),
        ("SELECT JSON_EXTRACT('{\"a\":1}', '$.')", 3143),
        ("SELECT JSON_EXTRACT('{\"a\":1}', 'x')", 3143),
        ("SELECT JSON_EXTRACT('{\"a\":1}', '$.a', 'bad')", 3143),
        ("SELECT JSON_SEARCH('{}')", 1582),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE cp (id INT PRIMARY KEY, options JSON)",
        r#"INSERT INTO cp VALUES (1,'{"language":"en","languages":["en","no"],"meta":{"x":null}}'),(2,'{"language":null}'),(3,'{"other":1}'),(4,NULL),(5,'[{"a":1},{"b":2}]')"#,
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::NULL => "NULL".to_string(),
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(got, *want, "{sql}");
    }
    for (sql, code) in errors {
        match c.query_drop(*sql).await {
            Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, *code, "{sql}: {e:?}"),
            other => panic!("{sql}: expected error {code}, got {other:?}"),
        }
    }
    // Laravel's `whereJsonContainsKey('options->language')` and
    // `whereJsonDoesntContainKey`, as binary-protocol prepared statements.
    let has: Vec<i64> = c
        .exec(
            "select id from `cp` where ifnull(json_contains_path(`options`, 'one', '$.\"language\"'), 0) and id > ? order by id",
            (0,),
        )
        .await
        .unwrap();
    assert_eq!(has, vec![1, 2]);
    let lacks: Vec<i64> = c
        .exec(
            "select id from `cp` where not ifnull(json_contains_path(`options`, 'one', '$.\"language\"'), 0) and id > ? order by id",
            (0,),
        )
        .await
        .unwrap();
    assert_eq!(lacks, vec![3, 4, 5]);
}

#[tokio::test]
async fn sum_of_a_comparison_matches_mysql() {
    // SUM and AVG of a comparison, a predicate, IF/CASE/COALESCE or an
    // integer function were DOUBLE; MySQL gives an exact DECIMAL (AVG at
    // scale 4), so `SUM(status = 'paid')` reached clients as 2.0. MIN/MAX
    // of a predicate, and a predicate over aggregates (`MAX(n) > 1`), came
    // back as the string "1" instead of an integer. Generated from MySQL
    // 8.4's answers: rows as `a,b;c,d`, and each column's type as decimal,
    // double, int or string.
    let cases: &[(&str, &str, &str)] = &[
        ("SELECT SUM(status='paid'), SUM(n>4), SUM(status<>'paid') FROM st", "2,2,2", "decimal,decimal,decimal"),
        ("SELECT SUM(status='paid') FROM st WHERE id>10", "NULL", "decimal"),
        ("SELECT g, SUM(status='paid'), SUM(n IS NULL) FROM st GROUP BY g ORDER BY g", "1,1,0;2,1,1", "int,decimal,decimal"),
        ("SELECT SUM(n BETWEEN 1 AND 5), SUM(status IN ('paid','void')), SUM(status LIKE 'p%'), SUM(status REGEXP '^p') FROM st", "2,3,2,2", "decimal,decimal,decimal,decimal"),
        ("SELECT SUM(NOT b), SUM(n>4 AND b), SUM(status='paid' OR n>6), SUM(n>4 XOR b), SUM(b IS TRUE) FROM st", "1,1,3,2,2", "decimal,decimal,decimal,decimal,decimal"),
        ("SELECT SUM(d>2), SUM(n<=>NULL), SUM(u>4), SUM(b=1), SUM(1=1), SUM(true), SUM(false) FROM st", "2,1,3,2,4,4,0", "decimal,decimal,decimal,decimal,decimal,decimal,decimal"),
        ("SELECT SUM(ISNULL(n)), SUM(EXISTS(SELECT 1)), SUM(id IN (SELECT n FROM st)) FROM st", "1,4,1", "decimal,decimal,decimal"),
        ("SELECT SUM(IF(status='paid',1,0)), SUM(CASE WHEN status='paid' THEN 1 ELSE 0 END), SUM(CASE WHEN n>4 THEN 1 END) FROM st", "2,2,2", "decimal,decimal,decimal"),
        ("SELECT SUM(IF(n>4,2,NULL)), SUM(IF(n>4,2.5,0)), SUM(IF(n>4,n,0)), SUM(IF(n>4,'1',0)) FROM st", "4,5.0,12,2", "decimal,decimal,decimal,double"),
        ("SELECT SUM(COALESCE(n,0)), SUM(IFNULL(n,0)), SUM(COALESCE(d,0)), SUM(CASE status WHEN 'paid' THEN n ELSE 0 END) FROM st", "15,15,6.75,3", "decimal,decimal,decimal,decimal"),
        ("SELECT SUM(CASE WHEN n>4 THEN 1.5 ELSE 0 END), SUM(CASE WHEN n>4 THEN 1 ELSE 0.5 END) FROM st", "3.0,3.0", "decimal,decimal"),
        ("SELECT SUM(u & 1), SUM(-(n>4)), SUM(ABS(n>4)), SUM(CHAR_LENGTH(status)), SUM(FIELD(status,'paid','open')) FROM st", "2,-2,2,16,4", "decimal,decimal,decimal,decimal,decimal"),
        ("SELECT SUM(status='paid')/COUNT(*), SUM(status='paid')*100, SUM(status='paid')+SUM(n), SUM(status='paid')/2 FROM st", "0.5000,200,17,1.0000", "decimal,decimal,decimal,decimal"),
        ("SELECT AVG(status='paid'), AVG(n>4), AVG(status='paid')*100, ROUND(AVG(status='paid')*100,1) FROM st", "0.5000,0.6667,50.0000,50.0", "decimal,decimal,decimal,decimal"),
        ("SELECT MAX(status='paid'), MIN(n>4), MAX(IF(n>4,1,0)), MAX(COALESCE(n,0)) FROM st", "1,0,1,7", "int,int,int,int"),
        ("SELECT g, MAX(n)>1, COUNT(*)=2, SUM(n>4) > 0 FROM st GROUP BY g ORDER BY g", "1,1,1,1;2,1,1,1", "int,int,int,int"),
        ("SELECT SUM(DISTINCT status='paid') FROM st", "1", "decimal"),
        ("SELECT SUM(status='paid') OVER (), SUM(n>4) OVER (ORDER BY id), AVG(status='paid') OVER (), AVG(n) OVER () FROM st ORDER BY id", "2,0,0.5000,5.0000;2,1,0.5000,5.0000;2,1,0.5000,5.0000;2,2,0.5000,5.0000", "decimal,decimal,decimal,decimal"),
        ("SELECT g FROM st GROUP BY g HAVING SUM(status='paid') = 1 ORDER BY g", "1;2", "int"),
        ("SELECT SUM(status='paid') FROM st GROUP BY g WITH ROLLUP", "1;1;2", "decimal"),
        ("SELECT * FROM (SELECT g, SUM(status='paid') s FROM st GROUP BY g) x ORDER BY g", "1,1;2,1", "int,decimal"),
        ("SELECT sc.region, SUM(st.status='paid'), AVG(st.n>4) FROM st JOIN sc ON sc.g=st.g GROUP BY sc.region ORDER BY sc.region", "nord,1,0.5000;sor,1,1.0000", "string,decimal,decimal"),
        ("SELECT g, paid, share FROM sv ORDER BY g", "1,1,0.5000;2,1,1.0000", "int,decimal,decimal"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE st (id INT PRIMARY KEY, status VARCHAR(10), n INT, d DECIMAL(6,2), b BOOLEAN, g INT, u INT UNSIGNED)",
        "INSERT INTO st VALUES (1,'paid',3,1.50,1,1,4),(2,'open',5,2.25,0,1,5),(3,'paid',NULL,NULL,NULL,2,6),(4,'void',7,3.00,1,2,7)",
        "CREATE TABLE sc (g INT PRIMARY KEY, region VARCHAR(10))",
        "INSERT INTO sc VALUES (1,'nord'),(2,'sor')",
        "CREATE VIEW sv AS SELECT g, SUM(status='paid') paid, AVG(n>4) share FROM st GROUP BY g",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    fn kind(t: MySqlColumnType) -> &'static str {
        match t {
            MySqlColumnType::MYSQL_TYPE_NEWDECIMAL | MySqlColumnType::MYSQL_TYPE_DECIMAL => {
                "decimal"
            }
            MySqlColumnType::MYSQL_TYPE_DOUBLE | MySqlColumnType::MYSQL_TYPE_FLOAT => "double",
            MySqlColumnType::MYSQL_TYPE_TINY
            | MySqlColumnType::MYSQL_TYPE_SHORT
            | MySqlColumnType::MYSQL_TYPE_INT24
            | MySqlColumnType::MYSQL_TYPE_LONG
            | MySqlColumnType::MYSQL_TYPE_LONGLONG => "int",
            _ => "string",
        }
    }
    fn render(rows: Vec<mysql_async::Row>) -> (String, String) {
        let types = rows
            .first()
            .map(|r| {
                r.columns_ref()
                    .iter()
                    .map(|c| kind(c.column_type()))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let values = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::NULL => "NULL".to_string(),
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        mysql_async::Value::Int(i) => i.to_string(),
                        mysql_async::Value::UInt(u) => u.to_string(),
                        mysql_async::Value::Double(f) => f.to_string(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        (values, types)
    }
    for (sql, want, types) in cases {
        let text: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let (got, got_types) = render(text);
        assert_eq!(got, *want, "{sql}");
        assert_eq!(got_types, *types, "{sql}");
        // The binary protocol encodes each value by its declared type, so a
        // value that disagrees with it would decode wrongly here.
        let binary: Vec<mysql_async::Row> = c
            .exec(*sql, ())
            .await
            .unwrap_or_else(|e| panic!("prepared {sql}: {e}"));
        let (got, got_types) = render(binary);
        assert_eq!(got, *want, "prepared {sql}");
        assert_eq!(got_types, *types, "prepared {sql}");
    }
}

#[tokio::test]
async fn temporal_literals_match_mysql() {
    // `DATE '…'`, `TIME '…'` and `TIMESTAMP '…'` were refused (1235). They
    // take MySQL's forms -- any punctuation, two-digit years, digits only,
    // TIME's day prefix, a fraction rounded to microseconds -- and an invalid
    // one is 1525 before the statement runs, as in MySQL. A negative TIME
    // read and printed with a sign on each part (`-10:-30:00`, and
    // `-00:30:00` as `00:30:00`). Generated from MySQL 8.4's answers; rows
    // as `a,b;c,d`, `OK` for a statement without rows, `E<code>` for an
    // error.
    let cases: &[(&str, &str)] = &[
        ("SELECT DATE '2024-01-15', TIME '10:30:00', TIMESTAMP '2024-01-15 10:30:00'", "2024-01-15,10:30:00,2024-01-15 10:30:00"),
        ("SELECT DATE '2024-1-5', DATE '20240115', DATE '240115', DATE '2024/01/15', DATE '99-01-15', DATE ' 2024-01-15 '", "2024-01-05,2024-01-15,2024-01-15,2024-01-15,1999-01-15,2024-01-15"),
        ("SELECT TIME '10:30', TIME '1030', TIME '103000', TIME '1 10:30', TIME '25:00:00', TIME '838:59:59'", "10:30:00,00:10:30,10:30:00,34:30:00,25:00:00,838:59:59"),
        ("SELECT TIME '-10:30:00', TIME '-0:30:00', TIME '10:30:00.25' > TIME '10:30:00.24' AND TIME '10:30:00.25' < TIME '10:30:00.26', TIME '10:30:00.9999995' = TIME '10:30:01', TIME '0.5' = TIME '00:00:00.5'", "-10:30:00,-00:30:00,1,1,1"),
        ("SELECT TIMESTAMP '2024-01-15T10:30:00', TIMESTAMP '20240115103000', TIMESTAMP '2024-01-15 10:30', TIMESTAMP '2024/01/15 10.30.00'", "2024-01-15 10:30:00,2024-01-15 10:30:00,2024-01-15 10:30:00,2024-01-15 10:30:00"),
        ("SELECT TIMESTAMP '2024-01-15 10:30:00.5' > TIMESTAMP '2024-01-15 10:30:00.49', TIMESTAMP '2024-12-31 23:59:59.9999995' = '2025-01-01 00:00:00', TIMESTAMP '2024-01-15 10:30:00.1234567' = TIMESTAMP '2024-01-15 10:30:00.123457'", "1,1,1"),
        ("SELECT DATE '2024-01-15' + INTERVAL 1 DAY, DATE '2024-01-31' + INTERVAL 1 MONTH, TIMESTAMP '2024-01-15 23:30:00' + INTERVAL 1 HOUR", "2024-01-16,2024-02-29,2024-01-16 00:30:00"),
        ("SELECT id FROM tl WHERE d = DATE '2024-01-15'", "1"),
        ("SELECT id FROM tl WHERE d = DATE '2024-01-15'", "1"),
        ("SELECT id FROM tl WHERE d BETWEEN DATE '2024-01-01' AND DATE '2024-02-01' ORDER BY id", "1"),
        ("SELECT id FROM tl WHERE dt < TIMESTAMP '2024-02-01 00:00:00' ORDER BY id", "1"),
        ("SELECT id FROM tl WHERE t < TIME '00:00:00' ORDER BY id", "2"),
        ("SELECT id FROM tl WHERE t > TIME '800:00:00' ORDER BY id", "3"),
        ("SELECT id FROM tl WHERE d IN (DATE '2024-01-15', DATE '2023-12-31') ORDER BY id", "1;3"),
        ("SELECT DATEDIFF(DATE '2024-03-01', DATE '2024-01-01'), DATE_FORMAT(DATE '2024-01-15', '%d.%m.%Y'), CONCAT(DATE '2024-01-15', 'x')", "60,15.01.2024,2024-01-15x"),
        ("SELECT DATE '2024-01-15' = '2024-01-15', DATE '2024-01-15' < DATE '2024-01-16', TIME '10:30:00' = '10:30:00'", "1,1,1"),
        ("SELECT GREATEST(DATE '2024-01-15', DATE '2024-02-01'), IF(1, DATE '2024-01-15', NULL)", "2024-02-01,2024-01-15"),
        ("SELECT id FROM tv ORDER BY id", "1;2"),
        ("INSERT INTO tl VALUES (4, DATE '2024-05-06', TIMESTAMP '2024-05-06 07:08:09', TIME '-00:30:00')", "OK"),
        ("UPDATE tl SET d = DATE '2024-06-01' WHERE id = 4", "OK"),
        ("SELECT d, dt, t FROM tl WHERE id = 4", "2024-06-01,2024-05-06 07:08:09,-00:30:00"),
        ("DELETE FROM tl WHERE d = DATE '2024-06-01'", "OK"),
        ("SELECT COUNT(*) FROM tl", "3"),
        ("SELECT CAST('-00:30:00' AS TIME), CAST('-10:30:00' AS TIME), t FROM tl WHERE id = 2", "-00:30:00,-10:30:00,-01:00:00"),
        ("SELECT DATE '2024-02-30'", "E1525"),
        ("SELECT DATE '2023-02-29'", "E1525"),
        ("SELECT DATE '0000-00-00'", "E1525"),
        ("SELECT DATE '2024-01-15 10:00:00'", "E1525"),
        ("SELECT DATE 'x'", "E1525"),
        ("SELECT TIME '839:00:00'", "E1525"),
        ("SELECT TIME '10:60:00'", "E1525"),
        ("SELECT TIME ''", "E1525"),
        ("SELECT TIMESTAMP '2024-01-15'", "E1525"),
        ("SELECT TIMESTAMP '2024-01-15 24:00:00'", "E1525"),
        ("SELECT id FROM tl WHERE 1 = 0 AND d = DATE '2024-13-01'", "E1525"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE tl (id INT PRIMARY KEY, d DATE, dt DATETIME, t TIME)",
        "INSERT INTO tl VALUES (1,'2024-01-15','2024-01-15 10:30:00','10:30:00'),(2,'2024-03-01','2024-03-01 00:00:00','-01:00:00'),(3,'2023-12-31',NULL,'838:59:59')",
        "CREATE VIEW tv AS SELECT id FROM tl WHERE d >= DATE '2024-01-01' AND t < TIME '12:00:00'",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
            Err(e) => panic!("{sql}: {e}"),
            Ok(rows) if rows.is_empty() && !sql.starts_with("SELECT") => "OK".to_string(),
            Ok(rows) => rows
                .into_iter()
                .map(|row| {
                    row.unwrap()
                        .into_iter()
                        .map(|v| match v {
                            mysql_async::Value::NULL => "NULL".to_string(),
                            mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                            other => format!("{other:?}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect::<Vec<_>>()
                .join(";"),
        };
        assert_eq!(got, *want, "{sql}");
    }
    // A literal beside a parameter, over the binary protocol.
    let ids: Vec<i64> = c
        .exec(
            "SELECT id FROM tl WHERE d >= DATE '2024-01-01' AND t < TIME '12:00:00' AND id > ? ORDER BY id",
            (0,),
        )
        .await
        .unwrap();
    assert_eq!(ids, vec![1, 2]);
    match c
        .exec_drop(
            "SELECT id FROM tl WHERE d = DATE '2024-02-30' AND id > ?",
            (0,),
        )
        .await
    {
        Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1525, "{e:?}"),
        other => panic!("expected 1525, got {other:?}"),
    }
}

#[tokio::test]
async fn bang_not_matches_mysql() {
    // MySQL's `!x` was a text rewrite into `(NOT (x))` that gave up -- and
    // the statement failed with 1064 -- inside parentheses (`SUM(!b)`,
    // `IF(!b, ...)`), before a string or `-1`, and read `!!1` as 1 where
    // MySQL's lexer reads `!!` as one `!`. It is parsed now, at MySQL's
    // precedence, also in the statements parsed again for `WITH ROLLUP`.
    // Generated from MySQL 8.4's answers; rows as `a,b;c,d`.
    let cases: &[(&str, &str)] = &[
        ("SELECT !1, !0, !NULL, !2, !-1, !1.5, !0.0", "0,1,NULL,0,0,0,1"),
        ("SELECT !'abc', !'1', !''", "1,0,1"),
        ("SELECT !!1, !!0, !!!1, !!NULL, ! !1", "0,1,1,NULL,1"),
        ("SELECT !b, !n, !s FROM bt ORDER BY id", "0,0,1;1,1,1;NULL,NULL,NULL;0,0,1"),
        ("SELECT SUM(!b), SUM(!n), AVG(!b) FROM bt", "1,1,0.3333"),
        ("SELECT IF(!b, 'y', 'n'), CASE WHEN !b THEN 1 ELSE 0 END FROM bt ORDER BY id", "n,0;y,1;n,0;n,0"),
        ("SELECT id FROM bt WHERE !b ORDER BY id", "2"),
        ("SELECT id FROM bt WHERE !(n > 1) ORDER BY id", "2;4"),
        ("SELECT id FROM bt WHERE NOT !b ORDER BY id", "1;4"),
        ("SELECT !1 + 1, !0 + 1, -!0, !1 * 5, 5 * !0", "1,2,-1,0,5"),
        ("SELECT !1 = 0, !(1 = 0), !1 = 1, !1 BETWEEN 0 AND 1, !1 IN (0)", "1,1,0,1,1"),
        ("SELECT !n > 0, !n IS NULL, !n LIKE '0', !n DIV 1 FROM bt ORDER BY id", "0,0,1,0;1,0,0,1;NULL,1,NULL,NULL;0,0,1,0"),
        ("SELECT !b AND 1, !b OR 0 FROM bt ORDER BY id", "0,0;1,1;NULL,NULL;0,0"),
        ("SELECT !1 | 2, !0 & 1, !1 ^ 1, !1 || 1", "2,1,1,1"),
        ("SELECT 1 != 2, 1 !=2, 3!=3", "1,1,0"),
        ("SELECT !EXISTS(SELECT 1 FROM bt WHERE id=9), !(SELECT 0)", "1,1"),
        ("SELECT !j->'$.k' FROM bt ORDER BY id", "0;0;NULL;0"),
        ("SELECT b, SUM(!n), COUNT(*) FROM bt GROUP BY b WITH ROLLUP ORDER BY GROUPING(b), b", "NULL,NULL,1;0,1,1;1,0,2;NULL,1,4"),
        ("SELECT j->'$.k' = 1 AS one, COUNT(*) FROM bt GROUP BY one WITH ROLLUP ORDER BY GROUPING(one), one", "NULL,1;0,1;1,2;NULL,4"),
        ("SELECT n << 1, !b FROM bt ORDER BY id", "6,0;0,1;NULL,NULL;18446744073709551612,0"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE bt (id INT PRIMARY KEY, b BOOLEAN, n INT, s VARCHAR(10), j JSON)",
        r#"INSERT INTO bt VALUES (1,1,3,'a','{"k":1}'),(2,0,0,'0','{"k":2}'),(3,NULL,NULL,NULL,NULL),(4,1,-2,'x','{"k":1}')"#,
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::NULL => "NULL".to_string(),
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(got, *want, "{sql}");
    }
    // The column is named as written, as in MySQL, not `(NOT (b))`.
    let rows: Vec<mysql_async::Row> = c.query("SELECT !b FROM bt WHERE id = 1").await.unwrap();
    assert_eq!(rows[0].columns_ref()[0].name_str(), "!b");
    // And over the binary protocol.
    let ids: Vec<i64> = c
        .exec("SELECT id FROM bt WHERE !b AND id > ? ORDER BY id", (0,))
        .await
        .unwrap();
    assert_eq!(ids, vec![2]);
    // A view keeps the expression's meaning when its text is read back:
    // `! !1` is two negations, `!!1` one.
    c.query_drop("CREATE VIEW bv AS SELECT ! !1 AS a, !!1 AS b, !(1=1) AS c, !1 = 0 AS d")
        .await
        .unwrap();
    let row: (i64, i64, i64, i64) = c.query_first("SELECT * FROM bv").await.unwrap().unwrap();
    assert_eq!(row, (1, 0, 0, 1));
}

#[tokio::test]
async fn temporal_values_in_arithmetic_match_mysql() {
    // A DATE, DATETIME or TIME where a number is wanted is its number in
    // MySQL: `YYYYMMDD`, `YYYYMMDDHHMMSS`, `[-]HHMMSS`, a DECIMAL with a
    // fraction of a second. `d + 0` was refused (1366); `SUM(d)`, `-d`,
    // `ABS(d)` and `d & 1` were NULL; `d = 20240115` was false; and
    // `CAST(d AS SIGNED)` was 2024. Also ROUND of a DOUBLE or a string, which
    // MySQL rounds half to even (`ROUND('2.5')` is 2, it was 3), and
    // ROUND/FLOOR/CEIL of one, which are DOUBLE. Generated from MySQL 8.4's
    // answers; rows as `a,b;c,d`.
    let cases: &[(&str, &str)] = &[
        ("SELECT d + 0, dt + 0, dt3 + 0, ts + 0, t + 0, t2 + 0 FROM ta ORDER BY id", "20240115,20240115103000,20240115103000.125,20240115103000,103000,-10203.45;NULL,NULL,NULL,NULL,NULL,NULL"),
        ("SELECT d - 1, dt - 1, t - 1, d * 2, t * 2, d / 2, t / 2 FROM ta WHERE id=1", "20240114,20240115102999,102999,40480230,206000,10120057.5000,51500.0000"),
        ("SELECT d + 1.5, dt + 0.5, t + 1e0, 1 + d, 2 * t FROM ta WHERE id=1", "20240116.5,20240115103000.5,103001,20240116,206000"),
        ("SELECT -d, -t, -dt FROM ta WHERE id=1", "-20240115,-103000,-20240115103000"),
        ("SELECT d DIV 100, d % 100, t DIV 100, t % 100, d & 1, t | 0, dt ^ 0 FROM ta WHERE id=1", "202401,15,1030,0,1,103000,20240115103000"),
        ("SELECT d + d, d - d, t - t, dt - d FROM ta WHERE id=1", "40480230,0,0,20240094862885"),
        ("SELECT SUM(d), SUM(t), AVG(d), SUM(dt), SUM(dt3), SUM(t2) FROM ta", "20240115,103000,20240115.0000,20240115103000,20240115103000.125,-10203.45"),
        ("SELECT MAX(d) + 0, MIN(t) + 0 FROM ta", "20240115,103000"),
        ("SELECT CAST('2024-01-15' AS DATE) + 0, DATE '2024-01-15' + 0, TIME '10:30:00' + 0, TIMESTAMP '2024-01-15 10:30:00' + 0, TIME '-10:30:00' + 0", "20240115,20240115,103000,20240115103000,-103000"),
        ("SELECT TIMESTAMP '2024-01-15 10:30:00.5' + 0, TIME '10:30:00.25' + 0", "20240115103000.5,103000.25"),
        ("SELECT ABS(d), ROUND(t), FLOOR(dt), CEIL(d), d + '1' FROM ta WHERE id=1", "20240115,103000,20240115103000,20240115,20240116"),
        ("SELECT d > 20240101, d = 20240115, t > 100000, dt = 20240115103000, 20240115 = d FROM ta WHERE id=1", "1,1,1,1,1"),
        ("SELECT DATE '2024-01-15' > 5, DATE '2024-01-15' = 20240115.5, TIME '10:30:00' = 103000.0", "1,0,1"),
        ("SELECT CAST(d AS SIGNED), CAST(t AS UNSIGNED), CAST(dt AS DECIMAL(20,2)), CAST(dt3 AS SIGNED), CAST(t2 AS SIGNED), CAST(d AS DOUBLE) FROM ta WHERE id=1", "20240115,103000,20240115103000.00,20240115103000,-10203,20240115"),
        ("SELECT id FROM ta WHERE d + 0 = 20240115", "1"),
        ("SELECT COUNT(*) FROM tk WHERE d = 20240115", "2"),
        ("SELECT COUNT(*) FROM tk WHERE d > 20240115", "1"),
        ("SELECT COUNT(*) FROM tk WHERE d BETWEEN 20240101 AND 20240131", "2"),
        ("SELECT COUNT(*) FROM tk WHERE d IN (20240115, 20231231)", "3"),
        ("SELECT COUNT(*) FROM tk WHERE dt >= 20240116000000", "2"),
        ("SELECT COUNT(*) FROM tk WHERE t < 110000", "2"),
        ("SELECT d + 0 AS n, COUNT(*) FROM tk GROUP BY n ORDER BY n", "20231231,1;20240115,2;20240201,1"),
        ("SELECT ROUND(1.5e0), ROUND('2.5'), FLOOR(1.5e0), CEIL('1.2'), FLOOR(1.5), CEIL(7), ROUND(2.5e0, 1), TRUNCATE(2.56e0, 0)", "2,2,1,2,1,7,2.5,2"),
        ("SELECT ROUND(0.5e0), ROUND(-2.5e0), ROUND(3.5e0), ROUND(0.125e0, 2), ROUND(25e0, -1), ROUND(35e0, -1), ROUND('0.5')", "0,-2,4,0.12,20,40,0"),
        ("SELECT ROUND(2.5), ROUND(-2.5), ROUND(0.125, 2), ROUND(25, -1), ROUND(35, -1)", "3,-3,0.13,30,40"),
    ];
    // Each column's type as decimal, double, int or string.
    let typed: &[(&str, &str, &str)] = &[
        (
            "SELECT d + 0, dt + 0, t + 0, dt3 + 0, d / 2 FROM ta WHERE id = 1",
            "20240115,20240115103000,103000,20240115103000.125,10120057.5000",
            "int,int,int,decimal,decimal",
        ),
        (
            "SELECT -d, ABS(d), ROUND(t), FLOOR(dt), d + '1' FROM ta WHERE id = 1",
            "-20240115,20240115,103000,20240115103000,20240116",
            "double,double,double,double,double",
        ),
        (
            "SELECT SUM(d), AVG(d), SUM(t) FROM ta",
            "20240115,20240115.0000,103000",
            "decimal,decimal,decimal",
        ),
        (
            "SELECT CAST(d AS SIGNED), CAST(dt AS DECIMAL(20,2)) FROM ta WHERE id = 1",
            "20240115,20240115103000.00",
            "int,decimal",
        ),
        (
            "SELECT ROUND(1.5e0), ROUND('2.5'), FLOOR(1.5e0), CEIL('1.2'), FLOOR(1.5), CEIL(7)",
            "2,2,1,2,1,7",
            "double,double,double,double,int,int",
        ),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE ta (id INT PRIMARY KEY, d DATE, dt DATETIME, dt3 DATETIME(3), ts TIMESTAMP NULL, t TIME, t2 TIME(2))",
        "INSERT INTO ta VALUES (1,'2024-01-15','2024-01-15 10:30:00','2024-01-15 10:30:00.125','2024-01-15 10:30:00','10:30:00','-01:02:03.45'),(2,NULL,NULL,NULL,NULL,NULL,NULL)",
        "CREATE TABLE tk (id INT PRIMARY KEY, d DATE, dt DATETIME, t TIME, KEY(d), KEY(dt), KEY(t))",
        "INSERT INTO tk VALUES (1,'2024-01-15','2024-01-15 05:30:00','10:30:00'),(2,'2024-01-15','2024-01-16 00:00:00','01:00:00'),(3,'2024-02-01','2024-02-01 12:00:00','23:00:00'),(4,'2023-12-31',NULL,NULL)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    fn render(rows: Vec<mysql_async::Row>) -> (String, String) {
        let types = rows
            .first()
            .map(|r| {
                r.columns_ref()
                    .iter()
                    .map(|c| match c.column_type() {
                        MySqlColumnType::MYSQL_TYPE_NEWDECIMAL => "decimal",
                        MySqlColumnType::MYSQL_TYPE_DOUBLE => "double",
                        MySqlColumnType::MYSQL_TYPE_TINY
                        | MySqlColumnType::MYSQL_TYPE_LONG
                        | MySqlColumnType::MYSQL_TYPE_LONGLONG => "int",
                        _ => "string",
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let values = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::NULL => "NULL".to_string(),
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        (values, types)
    }
    for (sql, want) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!(render(rows).0, *want, "{sql}");
    }
    for (sql, want, types) in typed {
        let rows: Vec<mysql_async::Row> =
            c.query(*sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let (got, got_types) = render(rows);
        assert_eq!(got, *want, "{sql}");
        assert_eq!(got_types, *types, "{sql}");
    }
    // A number against an indexed DATE, over the binary protocol.
    let ids: Vec<i64> = c
        .exec("SELECT id FROM tk WHERE d = ? ORDER BY id", (20240115,))
        .await
        .unwrap();
    assert_eq!(ids, vec![1, 2]);
}

#[tokio::test]
async fn fractional_seconds_match_mysql() {
    // A DATETIME(n), TIMESTAMP(n) or TIME(n) column -- and a plain DATETIME or
    // TIME, which is n = 0 -- rounds what is written to it to n digits, as
    // MySQL does, and sends exactly n digits. A value was stored as written
    // (`'10:30:00.5'` in a DATETIME stayed .5, so `= '10:30:01'` was false)
    // and always sent with six digits. Also `CAST(x AS DATETIME(n))` and the
    // temporal literals, and a literal's column keeps its written name.
    // Generated from MySQL 8.4's answers; rows as `a,b;c,d`, `OK` for a
    // statement without rows.
    let cases: &[(&str, &str)] = &[
        ("SELECT * FROM fs ORDER BY id", "1,2024-01-15 10:30:01,2024-01-15 10:30:00.126,10:30:01,10:30:00.13,2024-01-15 10:30:00.100000,1;2,2024-01-16 00:00:00,2025-01-01 00:00:00.000,-10:30:01,838:00:00.00,NULL,1;3,1970-01-01 00:00:00,1960-06-01 12:00:00.001,00:00:00,00:00:00.00,2024-01-01 00:00:00.000000,2"),
        ("SELECT a = '2024-01-15 10:30:01', b = '2024-01-15 10:30:00.126', c = '10:30:01', d = '10:30:00.13' FROM fs WHERE id = 1", "1,1,1,1"),
        ("SELECT b, d FROM fs WHERE b > '2024-06-01' ORDER BY id", "2025-01-01 00:00:00.000,838:00:00.00"),
        ("SELECT MAX(b), MIN(d), MAX(a), MIN(e) FROM fs", "2025-01-01 00:00:00.000,00:00:00.00,2024-01-16 00:00:00,2024-01-01 00:00:00.000000"),
        ("SELECT g, MAX(b) FROM fs GROUP BY g ORDER BY g", "1,2025-01-01 00:00:00.000;2,1960-06-01 12:00:00.001"),
        ("SELECT fs.b, fj.x FROM fs JOIN fj ON fj.fid = fs.id ORDER BY fs.id", "2024-01-15 10:30:00.126,2024-02-02 02:02:02.03;1960-06-01 12:00:00.001,2024-02-02 02:02:02.02"),
        ("SELECT * FROM fv ORDER BY id", "1,2024-01-15 10:30:00.126,10:30:00.13;2,2025-01-01 00:00:00.000,838:00:00.00;3,1960-06-01 12:00:00.001,00:00:00.00"),
        ("SELECT * FROM (SELECT b, d FROM fs) t ORDER BY b", "1960-06-01 12:00:00.001,00:00:00.00;2024-01-15 10:30:00.126,10:30:00.13;2025-01-01 00:00:00.000,838:00:00.00"),
        ("SELECT TIME '10:30:00.25', TIMESTAMP '2024-01-15 10:30:00.5', TIMESTAMP '2024-01-15 10:30:00.000'", "10:30:00.25,2024-01-15 10:30:00.5,2024-01-15 10:30:00.000"),
        ("SELECT CAST('2024-01-15 10:30:00.5' AS DATETIME), CAST('10:30:00.125' AS TIME(2)), CAST('2024-01-15 10:30:00.1' AS DATETIME(3)), CAST('10:30:00.5' AS TIME)", "2024-01-15 10:30:01,10:30:00.13,2024-01-15 10:30:00.100,10:30:01"),
        ("SELECT CAST(b AS DATETIME), CAST(b AS DATETIME(1)) FROM fs WHERE id = 1", "2024-01-15 10:30:00,2024-01-15 10:30:00.1"),
        ("UPDATE fs SET b = '2024-01-01 00:00:00.0004', d = '01:00:00.555' WHERE id = 1", "OK"),
        ("SELECT b, d FROM fs WHERE id = 1", "2024-01-01 00:00:00.000,01:00:00.56"),
        ("INSERT INTO fs (id, b) VALUES (9, '2024-03-03 03:03:03.9995')", "OK"),
        ("SELECT b FROM fs WHERE id = 9", "2024-03-03 03:03:04.000"),
        ("INSERT INTO fs (id, b) SELECT 10, x FROM fj WHERE id = 1", "OK"),
        ("SELECT b FROM fs WHERE id = 10", "2024-02-02 02:02:02.030"),
        ("SELECT COUNT(*) FROM fs WHERE b = '2024-01-01 00:00:00'", "1"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE fs (id INT PRIMARY KEY, a DATETIME, b DATETIME(3), c TIME, d TIME(2), e TIMESTAMP(6) NULL, g INT)",
        "INSERT INTO fs VALUES (1,'2024-01-15 10:30:00.5','2024-01-15 10:30:00.1256','10:30:00.5','10:30:00.125','2024-01-15 10:30:00.1',1),(2,'2024-01-15 23:59:59.9999','2024-12-31 23:59:59.9996','-10:30:00.5','837:59:59.999',NULL,1),(3,'1969-12-31 23:59:59.5','1960-06-01 12:00:00.0005','00:00:00.4','-00:00:00.004','2024-01-01 00:00:00',2)",
        "CREATE TABLE fj (id INT PRIMARY KEY, fid INT, x DATETIME(2))",
        "INSERT INTO fj VALUES (1,1,'2024-02-02 02:02:02.025'),(2,3,'2024-02-02 02:02:02.015')",
        "CREATE VIEW fv AS SELECT id, b, d FROM fs",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Err(e) => panic!("{sql}: {e}"),
            Ok(rows) if rows.is_empty() && !sql.starts_with("SELECT") => "OK".to_string(),
            Ok(rows) => rows
                .into_iter()
                .map(|row| {
                    row.unwrap()
                        .into_iter()
                        .map(|v| match v {
                            mysql_async::Value::NULL => "NULL".to_string(),
                            mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                            other => format!("{other:?}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect::<Vec<_>>()
                .join(";"),
        };
        assert_eq!(got, *want, "{sql}");
    }
    // The result metadata gives the digits, as MySQL's does.
    let rows: Vec<mysql_async::Row> = c
        .query("SELECT a, b, c, d, e, TIME '10:30:00.25', CAST('1:2:3' AS TIME(4)) FROM fs WHERE id = 3")
        .await
        .unwrap();
    let decimals: Vec<u8> = rows[0].columns_ref().iter().map(|c| c.decimals()).collect();
    assert_eq!(decimals, vec![0, 3, 0, 2, 6, 2, 4]);
    assert_eq!(rows[0].columns_ref()[5].name_str(), "TIME '10:30:00.25'");
    // A bound parameter is rounded on the way in, and the binary protocol
    // reads the stored value back.
    c.exec_drop(
        "INSERT INTO fs (id, b, d) VALUES (?, ?, ?)",
        (20, "2024-05-05 05:05:05.0015", "01:02:03.005"),
    )
    .await
    .unwrap();
    let (b, d): (String, String) = c
        .exec_first(
            "SELECT CAST(b AS CHAR), CAST(d AS CHAR) FROM fs WHERE id = ?",
            (20,),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(b.starts_with("2024-05-05 05:05:05.002"), "{b}");
    assert!(d.starts_with("01:02:03.01"), "{d}");
}

#[tokio::test]
async fn date_strings_match_mysql() {
    // Text and numbers are read as dates and times the way MySQL reads them
    // -- in CAST, a date or time function's argument, a comparison, and a
    // value written to a DATE, DATETIME or TIME column: `'20240115'`,
    // `'240115'`, `'2024/01/15'`, `'2024.1.5'`, `'24-01-15'` (2024),
    // `'2024-01-15T10:30'`, `'103000'` and `'1 10:30:00'` as a TIME,
    // `20240115` and `103000` as numbers. Only `YYYY-MM-DD[ HH:MM:SS]` and
    // `HH:MM:SS` used to be read; the rest were NULL in a SELECT and refused
    // with 1366 by an INSERT. Text after the value is dropped in a SELECT and
    // refused by an INSERT, with MySQL's 1292. Generated from MySQL 8.4's
    // answers; rows as `a,b;c,d`, `OK` for a statement, `E<code>` for an
    // error.
    let cases: &[(&str, &str)] = &[
        ("SELECT CAST('20240115' AS DATE), CAST('240115' AS DATE), CAST('2024/01/15' AS DATE), CAST('2024.1.5' AS DATE), CAST('24-01-15' AS DATE), CAST('70-01-15' AS DATE), CAST('0024-01-30' AS DATE)", "2024-01-15,2024-01-15,2024-01-15,2024-01-05,2024-01-15,1970-01-15,0024-01-30"),
        ("SELECT CAST('20240115103000' AS DATETIME), CAST('240115103000' AS DATETIME), CAST('2024/01/15 10.30.00' AS DATETIME), CAST('2024-01-15T10:30' AS DATETIME), CAST('20240115T103000' AS DATETIME), CAST('2024-01-15 10' AS DATETIME), CAST('2024^01^15 1:2:3' AS DATETIME)", "2024-01-15 10:30:00,2024-01-15 10:30:00,2024-01-15 10:30:00,2024-01-15 10:30:00,2024-01-15 10:30:00,2024-01-15 10:00:00,2024-01-15 01:02:03"),
        ("SELECT CAST('2024-01-15x' AS DATE), CAST('2024-01-15 junk' AS DATE), CAST('2024-01-15.5' AS DATETIME), CAST('2024-01-15 10:30:00 PM' AS DATETIME), CAST(' 2024-01-15  ' AS DATE)", "2024-01-15,2024-01-15,2024-01-15 05:00:00,2024-01-15 10:30:00,2024-01-15"),
        ("SELECT CAST('2024011' AS DATE), CAST('2024-13-01' AS DATE), CAST('2024-02-30' AS DATE), CAST('2024-01' AS DATE), CAST('abc' AS DATE), CAST('' AS DATE), CAST('2024 01 15' AS DATE), CAST('0000-00-00' AS DATE)", "NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL"),
        ("SELECT CAST('2024-01-15 10:30:00.1234567' AS DATETIME(6)), CAST('2024-01-15 10:30:00.4999999' AS DATETIME), CAST('2024-01-15 10:30:00.12345649' AS DATETIME(6))", "2024-01-15 10:30:00.123457,2024-01-15 10:30:01,2024-01-15 10:30:00.123456"),
        ("SELECT CAST('103000' AS TIME), CAST('1030' AS TIME), CAST('30' AS TIME), CAST('10:30' AS TIME), CAST('1 10:30:00' AS TIME), CAST('-103000' AS TIME), CAST(':30' AS TIME), CAST('2 3:4' AS TIME)", "10:30:00,00:10:30,00:00:30,10:30:00,34:30:00,-10:30:00,00:30:00,51:04:00"),
        ("SELECT CAST('2024-01-15 10:30:00' AS TIME), CAST('20240115103000' AS TIME), CAST('2024-01-15' AS TIME), CAST('839:00:00' AS TIME), CAST('-839:00:00' AS TIME), CAST('10:60:00' AS TIME), CAST('1e3' AS TIME), CAST('x' AS TIME)", "10:30:00,10:30:00,00:20:24,838:59:59,-838:59:59,NULL,NULL,NULL"),
        ("SELECT CAST('10.30' AS TIME(6)), CAST('.5' AS TIME(6)), CAST('10:30:00.12345649' AS TIME(6)), CAST('12x' AS TIME), CAST('--10:30' AS TIME)", "00:00:10.300000,00:00:00.500000,10:30:00.123457,00:00:12,NULL"),
        ("SELECT CAST(20240115 AS DATE), CAST(240115 AS DATE), CAST(101 AS DATE), CAST(99 AS DATE), CAST(1000101 AS DATE), CAST(20240115103000 AS DATETIME), CAST(1231235959 AS DATETIME), CAST(20240115.5 AS DATE)", "2024-01-15,2024-01-15,2000-01-01,NULL,0100-01-01,2024-01-15 10:30:00,2000-12-31 23:59:59,2024-01-15"),
        ("SELECT CAST(103000 AS TIME), CAST(1030.7 AS TIME(1)), CAST(-1030 AS TIME), CAST(8390000 AS TIME), CAST(20240115103000 AS TIME), CAST(1060 AS TIME)", "10:30:00,00:10:30.7,-00:10:30,NULL,10:30:00,NULL"),
        ("SELECT YEAR('20240115'), MONTH('2024/01/15'), DAY(20240115), DAYOFWEEK('20240115'), DATEDIFF('20240115', '2024/01/01'), TO_DAYS('240115'), LAST_DAY('2024/02/03')", "2024,1,15,2,14,739265,2024-02-29"),
        ("SELECT DATE('20240115103000'), TIME('103000'), HOUR('103000'), MINUTE('10:30'), SECOND(103005), HOUR('100:00:00'), DATE_FORMAT('2024.01.15', '%Y-%m-%d'), DAYNAME('20240115')", "2024-01-15,10:30:00,10,30,5,100,2024-01-15,Monday"),
        ("SELECT DATE_ADD('20240115', INTERVAL 1 DAY), DATE_ADD('20240115103000', INTERVAL 1 SECOND), DATE_ADD(20240115, INTERVAL 1 DAY), DATE_SUB('2024/01/15', INTERVAL 1 MONTH)", "2024-01-16,2024-01-15 10:30:01,2024-01-16,2023-12-15"),
        ("SELECT '20240115' = DATE '2024-01-15', '2024/01/15' < DATE '2024-01-16', DATE '2024-01-15' = '2024-01-15 10:00:00'", "1,1,0"),
        ("INSERT INTO td VALUES (1, '20240115', '20240115103000', '103000')", "OK"),
        ("INSERT INTO td VALUES (2, '2024/01/16', '2024/01/16 10.30.00.5', '10:30')", "OK"),
        ("INSERT INTO td VALUES (3, 20240117, 20240117103000.25, 1030.5)", "OK"),
        ("INSERT INTO td VALUES (4, '240118', '2024-01-18T10:30', '1 10:30:00')", "OK"),
        ("INSERT INTO td VALUES (5, '2024-01-19 10:30:00', '2024-01-19', '2024-01-19 10:30:00')", "OK"),
        ("INSERT INTO td (id, d) VALUES (10, '2024-01-15x')", "E1292"),
        ("INSERT INTO td (id, d) VALUES (11, '2024011')", "E1292"),
        ("INSERT INTO td (id, d) VALUES (12, 240119.5)", "E1292"),
        ("INSERT INTO td (id, d) VALUES (13, 99)", "E1292"),
        ("INSERT INTO td (id, dt) VALUES (14, '2024-01-15 10:30:00 PM')", "E1292"),
        ("INSERT INTO td (id, t) VALUES (15, '839:00:00')", "E1292"),
        ("INSERT INTO td (id, t) VALUES (16, '10:30:00x')", "E1292"),
        ("INSERT INTO td (id, d) VALUES (17, 'abc')", "E1292"),
        ("SELECT id, d, dt, t FROM td ORDER BY id", "1,2024-01-15,2024-01-15 10:30:00.000000,10:30:00.000000;2,2024-01-16,2024-01-16 10:30:00.500000,10:30:00.000000;3,2024-01-17,2024-01-17 10:30:00.250000,00:10:30.500000;4,2024-01-18,2024-01-18 10:30:00.000000,34:30:00.000000;5,2024-01-19,2024-01-19 00:00:00.000000,10:30:00.000000"),
        ("SELECT id FROM td WHERE d = '20240115'", "1"),
        ("SELECT id FROM td WHERE d > '2024/01/16' ORDER BY id", "3;4;5"),
        ("SELECT id FROM td WHERE d BETWEEN '20240115' AND '2024.01.16' ORDER BY id", "1;2"),
        ("SELECT id FROM td WHERE dt = '20240115103000'", "1"),
        ("SELECT id FROM td WHERE d IN ('20240115', '2024/01/17') ORDER BY id", "1;3"),
        ("SELECT id FROM td WHERE t = '103000' ORDER BY id", "1;2;5"),
        ("SELECT id FROM td WHERE d = '2024-01-15 00:00:00'", "1"),
        ("SELECT id FROM td WHERE d = '2024-01-15 10:00:00'", ""),
        ("UPDATE td SET d = '20250101', t = 235959 WHERE id = 4", "OK"),
        ("SELECT d, t FROM td WHERE id = 4", "2025-01-01,23:59:59.000000"),
        ("UPDATE td SET d = '2025-01-01x' WHERE id = 4", "E1292"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE td (id INT PRIMARY KEY, d DATE, dt DATETIME(6), t TIME(6))")
        .await
        .unwrap();
    for (sql, want) in cases {
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
            Err(e) => panic!("{sql}: {e}"),
            Ok(rows) if rows.is_empty() && !sql.starts_with("SELECT") => "OK".to_string(),
            Ok(rows) => rows
                .into_iter()
                .map(|row| {
                    row.unwrap()
                        .into_iter()
                        .map(|v| match v {
                            mysql_async::Value::NULL => "NULL".to_string(),
                            mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                            other => format!("{other:?}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect::<Vec<_>>()
                .join(";"),
        };
        assert_eq!(got, *want, "{sql}");
    }
    // Bound parameters over the binary protocol: a number and text in
    // MySQL's other forms.
    c.exec_drop(
        "INSERT INTO td (id, d, t) VALUES (?, ?, ?)",
        (30, 20240130, "1030"),
    )
    .await
    .unwrap();
    let ids: Vec<i64> = c
        .query("SELECT id FROM td WHERE d = '2024-01-30' AND t = '00:10:30'")
        .await
        .unwrap();
    assert_eq!(ids, vec![30]);
    let ids: Vec<i64> = c
        .exec("SELECT id FROM td WHERE d = ? ORDER BY id", ("2024/01/30",))
        .await
        .unwrap();
    assert_eq!(ids, vec![30]);
}

#[tokio::test]
async fn year_type_matches_mysql() {
    // A YEAR column, as in MySQL: 1-69 is 2001-2069 and 70-99 1970-1999, `0`
    // is 0000 but `'0'` 2000, a fraction rounds, a date gives its year; 1900,
    // 2156 and -1 are out of range (1264), `'abc'` not a number (1366),
    // `'2024x'` truncated (1265); `YEAR(2)` is 1818. A column's value goes
    // out as `0000`, an expression's (`MIN(y)`, `CAST(x AS YEAR)`) as it is.
    // The type was refused with 1235. Generated from MySQL 8.4's answers;
    // rows as `a,b;c,d`, `OK` for a statement, `E<code>` for an error.
    let cases: &[(&str, &str)] = &[
        ("CREATE TABLE ty2 (a YEAR(2))", "E1818"),
        ("CREATE TABLE ty2 (a YEAR(4), b YEAR NOT NULL DEFAULT 2000, c YEAR DEFAULT '24')", "OK"),
        ("INSERT INTO ty VALUES (1, 2024), (2, '2024'), (3, 24), (4, '24'), (5, 0), (6, '0'), (7, '00'), (8, 70), (9, 1901), (10, 2155)", "OK"),
        ("INSERT INTO ty VALUES (14, 2024.6), (17, DATE '2023-05-06'), (18, '1999.5'), (19, NULL), (20, 69), (21, '0000')", "OK"),
        ("INSERT INTO ty VALUES (11, 1900)", "E1264"),
        ("INSERT INTO ty VALUES (12, 2156)", "E1264"),
        ("INSERT INTO ty VALUES (13, 'abc')", "E1366"),
        ("INSERT INTO ty VALUES (15, '2024x')", "E1265"),
        ("INSERT INTO ty VALUES (16, -1)", "E1264"),
        ("INSERT INTO ty VALUES (22, 99.5)", "E1264"),
        ("SELECT id, y FROM ty ORDER BY id", "1,2024;2,2024;3,2024;4,2024;5,0000;6,2000;7,2000;8,1970;9,1901;10,2155;14,2025;17,2023;18,2000;19,NULL;20,2069;21,0000"),
        ("SELECT y + 1, y * 2, y = 2024, y = '2024', y DIV 100, -y FROM ty WHERE id = 1", "2025,4048,1,1,20,-2024"),
        ("SELECT id, y FROM ty WHERE y < 2000 ORDER BY id", "5,0000;8,1970;9,1901;21,0000"),
        ("SELECT id FROM ty WHERE y BETWEEN 1990 AND 2001 ORDER BY id", "6;7;18"),
        ("SELECT id FROM ty ORDER BY y, id", "19;5;21;9;8;6;7;18;17;1;2;3;4;14;20;10"),
        ("SELECT MIN(y), MAX(y), SUM(y), AVG(y), COUNT(DISTINCT y) FROM ty", "0,2155,26239,1749.2667,9"),
        ("SELECT CAST(y AS SIGNED), IFNULL(y, 0) FROM ty WHERE id = 5", "0,0"),
        ("SELECT CAST(2024 AS YEAR), CAST('24' AS YEAR), CAST(24 AS YEAR), CAST(1900 AS YEAR), CAST(DATE '2023-05-06' AS YEAR), CAST('abc' AS YEAR), CAST('0' AS YEAR), CAST(0 AS YEAR)", "2024,2024,2024,NULL,2023,NULL,2000,0"),
        ("SELECT YEAR('2024-01-15'), YEAR(DATE '2024-01-15') + 0", "2024,2024"),
        ("INSERT INTO ty2 (a) VALUES (0)", "OK"),
        ("SELECT a, b, c FROM ty2", "0000,2000,2024"),
        ("UPDATE ty SET y = y + 1 WHERE id = 1", "OK"),
        ("UPDATE ty SET y = 2155 + 1 WHERE id = 1", "E1264"),
        ("SELECT y FROM ty WHERE id = 1", "2025"),
        ("SHOW COLUMNS FROM ty", "id,int,NO,PRI,NULL,;y,year,YES,MUL,NULL,"),
        ("SELECT DATA_TYPE, COLUMN_TYPE, NUMERIC_PRECISION FROM information_schema.COLUMNS WHERE TABLE_NAME = 'ty' AND COLUMN_NAME = 'y'", "year,year,NULL"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE ty (id INT PRIMARY KEY, y YEAR, KEY(y))")
        .await
        .unwrap();
    for (sql, want) in cases {
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
            Err(e) => panic!("{sql}: {e}"),
            Ok(rows)
                if rows.is_empty() && !sql.starts_with("SELECT") && !sql.starts_with("SHOW") =>
            {
                "OK".to_string()
            }
            Ok(rows) => rows
                .into_iter()
                .map(|row| {
                    row.unwrap()
                        .into_iter()
                        .map(|v| match v {
                            mysql_async::Value::NULL => "NULL".to_string(),
                            mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                            other => format!("{other:?}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect::<Vec<_>>()
                .join(";"),
        };
        assert_eq!(got, *want, "{sql}");
    }
    // The column is described as MySQL describes it: YEAR, four wide,
    // UNSIGNED ZEROFILL; an expression's YEAR UNSIGNED BINARY. Grouped,
    // `YEAR(d)` is an integer, as in MySQL.
    use mysql_async::consts::ColumnFlags as F;
    let rows: Vec<mysql_async::Row> = c
        .query("SELECT y, CAST(0 AS YEAR), YEAR('2024-01-15') FROM ty WHERE id = 5")
        .await
        .unwrap();
    let rows_min: Vec<mysql_async::Row> = c.query("SELECT MIN(y) FROM ty").await.unwrap();
    let columns = rows[0]
        .columns_ref()
        .iter()
        .chain(rows_min[0].columns_ref())
        .collect::<Vec<_>>();
    for (i, column) in columns.iter().enumerate() {
        let name = column.name_str();
        assert_eq!(
            column.column_type(),
            MySqlColumnType::MYSQL_TYPE_YEAR,
            "{name}"
        );
        assert_eq!(column.column_length(), 4, "{name}");
        let flags = if i == 0 {
            F::UNSIGNED_FLAG | F::ZEROFILL_FLAG
        } else {
            F::UNSIGNED_FLAG | F::BINARY_FLAG
        };
        assert!(column.flags().contains(flags), "{name}");
        assert_eq!(i == 0, column.flags().contains(F::ZEROFILL_FLAG), "{name}");
    }
    let rows: Vec<mysql_async::Row> = c
        .query("SELECT YEAR(CAST('2024-01-15' AS DATE)) AS g, COUNT(*) FROM ty GROUP BY g")
        .await
        .unwrap();
    assert_eq!(
        rows[0].columns_ref()[0].column_type(),
        MySqlColumnType::MYSQL_TYPE_LONGLONG
    );
    // Over the binary protocol a YEAR is two bytes, and a bound parameter
    // is written by the YEAR rules.
    c.exec_drop("INSERT INTO ty VALUES (?, ?)", (30, 45))
        .await
        .unwrap();
    c.exec_drop("INSERT INTO ty VALUES (?, ?)", (31, "1999"))
        .await
        .unwrap();
    let years: Vec<(i64, u16)> = c
        .exec(
            "SELECT id, y FROM ty WHERE id IN (?, ?, ?) ORDER BY id",
            (5, 30, 31),
        )
        .await
        .unwrap();
    assert_eq!(years, vec![(5, 0), (30, 2045), (31, 1999)]);
    let err = c
        .exec_drop("INSERT INTO ty VALUES (?, ?)", (32, 1800))
        .await
        .unwrap_err();
    assert!(
        matches!(err, mysql_async::Error::Server(ref e) if e.code == 1264),
        "{err}"
    );
}

#[tokio::test]
async fn time_addition_matches_mysql() {
    // TIMESTAMP(x), TIMESTAMP(x, t), ADDTIME(x, t) and SUBTIME(x, t), which
    // were unknown functions (1235). TIMESTAMP is a DATETIME; ADDTIME of a
    // TIME is a TIME, of a DATE or DATETIME a DATETIME, and of text or a
    // number text -- a time, or a datetime when it reads as one. A time sum
    // is clipped to 838:59:59, a datetime beyond 9999 or before 0001 is
    // NULL, and so is a datetime added. The digits are the most the
    // arguments have. Generated from MySQL 8.4's answers; rows as
    // `a,b;c,d`, `E<code>` for an error.
    let cases: &[(&str, &str)] = &[
        ("SELECT TIMESTAMP('2024-01-02'), TIMESTAMP('2024-01-02 03:04:05.123'), TIMESTAMP('2024-01-02 03:04:05.123456789'), TIMESTAMP(20240102), TIMESTAMP(20240102030405), TIMESTAMP('2024/01/02 10.11.12')", "2024-01-02 00:00:00,2024-01-02 03:04:05.123,2024-01-02 03:04:05.123457,2024-01-02 00:00:00,2024-01-02 03:04:05,2024-01-02 10:11:12"),
        ("SELECT TIMESTAMP('2024-01-02', '12:00:00'), TIMESTAMP('2024-01-02 23:00:00', '02:00:00'), TIMESTAMP('2024-12-31 23:00:00', '02:00:00.5'), TIMESTAMP('2024-01-02', '-01:00:00'), TIMESTAMP('2024-01-02', '1 02:00:00'), TIMESTAMP(20240102, 10.5)", "2024-01-02 12:00:00,2024-01-03 01:00:00,2025-01-01 01:00:00.5,2024-01-01 23:00:00,2024-01-03 02:00:00,2024-01-02 00:00:10.5"),
        ("SELECT TIMESTAMP('abc'), TIMESTAMP('2024-02-30'), TIMESTAMP('2024-01-02', 'abc'), TIMESTAMP(NULL), TIMESTAMP('2024-01-02', NULL), TIMESTAMP('9999-12-31 23:00:00', '02:00:00'), TIMESTAMP('0001-01-01 00:30:00', '-01:00:00')", "NULL,NULL,NULL,NULL,NULL,NULL,NULL"),
        ("SELECT TIMESTAMP('2024-01-02', '900:00:00'), TIMESTAMP('2024-01-02', '2024-01-02 01:00:00'), TIMESTAMP(DATE '2024-01-02', TIME '01:00:00.5')", "2024-02-05 22:59:59,NULL,2024-01-02 01:00:00.5"),
        ("SELECT ADDTIME('2024-01-02 03:04:05', '01:00:00'), ADDTIME('2024-01-02 23:04:05', '1 01:00:00'), ADDTIME('2024-01-02 03:04:05.5', '00:00:00.6'), ADDTIME('2024-01-02 01:00:00', '-900:00:00')", "2024-01-02 04:04:05,2024-01-04 00:04:05,2024-01-02 03:04:06.100000,2023-11-28 02:00:01"),
        ("SELECT ADDTIME('03:04:05', '01:00:00'), ADDTIME('23:00:00', '02:00:00'), ADDTIME('800:00:00', '100:00:00'), ADDTIME('-01:00:00', '00:30:00'), ADDTIME('01:00:00', '-02:00:00'), ADDTIME('01:00:00.5', '00:00:00.25'), ADDTIME('2024-01-02', '01:00:00')", "04:04:05,25:00:00,838:59:59,-00:30:00,-01:00:00,01:00:00.750000,01:20:24"),
        ("SELECT ADDTIME('abc', '01:00:00'), ADDTIME('01:00:00', 'abc'), ADDTIME('01:00:00', '2024-01-02 01:00:00'), ADDTIME(NULL, '01:00:00'), ADDTIME('0000-00-00 01:00:00', '01:00:00')", "NULL,NULL,NULL,NULL,NULL"),
        ("SELECT ADDTIME(10000, 100), ADDTIME(20240102030405, 100), ADDTIME(1.5, 1), ADDTIME('1', 1), ADDTIME('10:00:00', 1e1), ADDTIME(CAST('10:00:00.5' AS TIME(1)), '01:00:00')", "01:01:00,2024-01-02 03:05:05,00:00:02.500000,00:00:02,10:00:10,11:00:00.5"),
        ("SELECT SUBTIME('2024-01-02 00:30:00', '01:00:00'), SUBTIME('01:00:00', '02:00:00'), SUBTIME('-838:00:00', '10:00:00'), SUBTIME(DATE '2024-01-02', '00:00:01')", "2024-01-01 23:30:00,-01:00:00,-838:59:59,2024-01-01 23:59:59"),
        ("SELECT TIMESTAMP(d), TIMESTAMP(dt3), TIMESTAMP(s), TIMESTAMP(d, t), TIMESTAMP(d, t6), TIMESTAMP(dt3, t6), TIMESTAMP(s, t), TIMESTAMP(dt, dt) FROM ta ORDER BY id", "2024-01-31 00:00:00,2024-01-31 23:59:59.123,2024-03-01 10:00:00.000000,2024-01-31 10:00:00,2024-01-30 22:29:59.500000,2024-01-31 22:29:58.623000,2024-03-01 20:00:00.000000,NULL;NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL"),
        ("SELECT ADDTIME(dt, t), ADDTIME(dt3, t6), ADDTIME(d, '25:00:00'), ADDTIME(t, t), ADDTIME(t, t6), ADDTIME(t, '830:00:00'), ADDTIME(t, '-830:00:00'), ADDTIME(s, t), ADDTIME(t, dt), ADDTIME('01:00:00', d) FROM ta ORDER BY id", "2024-02-01 09:59:59,2024-01-31 22:29:58.623000,2024-02-01 01:00:00,20:00:00,08:29:59.500000,838:59:59,-820:00:00,2024-03-01 20:00:00,NULL,745:00:00;NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL"),
        ("SELECT SUBTIME(dt, t), SUBTIME(t, t6), SUBTIME(t, '-830:00:00') FROM ta ORDER BY id", "2024-01-31 13:59:59,11:30:00.500000,838:59:59;NULL,NULL,NULL"),
        ("SELECT id FROM ta WHERE ADDTIME(dt, '00:00:01') = '2024-02-01 00:00:00'", "1"),
        ("SELECT id FROM ta WHERE TIMESTAMP(d, t) > '2024-01-31 09:00:00'", "1"),
        ("SELECT TIMESTAMP('2024-01-02') + 0, DATE(TIMESTAMP('2024-01-02', '25:00:00')), TIMESTAMP('2024-01-02') = '2024-01-02 00:00:00', CONCAT(ADDTIME('01:00:00.5', '00:00:00'), 'x')", "20240102000000,2024-01-03,1,01:00:00.500000x"),
        ("SELECT d, ADDTIME(t, '00:00:00.5'), TIMESTAMP(d, t) FROM ta GROUP BY d, t ORDER BY d", "NULL,NULL,NULL;2024-01-31,10:00:00.5,2024-01-31 10:00:00"),
        ("SELECT TIMESTAMP()", "E1064"),
        ("SELECT TIMESTAMP(1, 2, 3)", "E1064"),
        ("SELECT ADDTIME('1')", "E1582"),
        ("SELECT SUBTIME('1', '2', '3')", "E1582"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE ta (id INT PRIMARY KEY, d DATE, dt DATETIME, dt3 DATETIME(3), t TIME, t6 TIME(6), s VARCHAR(40))",
        "INSERT INTO ta VALUES (1, '2024-01-31', '2024-01-31 23:59:59', '2024-01-31 23:59:59.123', '10:00:00', '-01:30:00.5', '2024-03-01 10:00:00')",
        "INSERT INTO ta VALUES (2, NULL, NULL, NULL, NULL, NULL, NULL)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
            Err(e) => panic!("{sql}: {e}"),
            Ok(rows) => rows
                .into_iter()
                .map(|row| {
                    row.unwrap()
                        .into_iter()
                        .map(|v| match v {
                            mysql_async::Value::NULL => "NULL".to_string(),
                            mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                            other => format!("{other:?}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect::<Vec<_>>()
                .join(";"),
        };
        assert_eq!(got, *want, "{sql}");
    }
    // The type and digits MySQL gives each, a column of NULLs included.
    use mysql_async::consts::ColumnType as T;
    for (sql, want) in [
        (
            "SELECT TIMESTAMP(d, t6), ADDTIME(t, t6), ADDTIME(dt3, '00:00:01'), TIMESTAMP('2024-01-02 03:04:05.123'), TIMESTAMP(s), SUBTIME(d, t) FROM ta WHERE id = 1",
            vec![
                (T::MYSQL_TYPE_DATETIME, 6),
                (T::MYSQL_TYPE_TIME, 6),
                (T::MYSQL_TYPE_DATETIME, 3),
                (T::MYSQL_TYPE_DATETIME, 3),
                (T::MYSQL_TYPE_DATETIME, 6),
                (T::MYSQL_TYPE_DATETIME, 0),
            ],
        ),
        (
            "SELECT TIMESTAMP(dt, dt), ADDTIME(t, dt), SUBTIME(d, dt) FROM ta",
            vec![
                (T::MYSQL_TYPE_DATETIME, 0),
                (T::MYSQL_TYPE_TIME, 0),
                (T::MYSQL_TYPE_DATETIME, 0),
            ],
        ),
        (
            "SELECT TIMESTAMP('abc'), TIMESTAMP('2024-01-02', '01:00:00.25')",
            vec![(T::MYSQL_TYPE_DATETIME, 6), (T::MYSQL_TYPE_DATETIME, 2)],
        ),
    ] {
        let rows: Vec<mysql_async::Row> = c.query(sql).await.unwrap();
        let got: Vec<_> = rows[0]
            .columns_ref()
            .iter()
            .map(|c| (c.column_type(), c.decimals()))
            .collect();
        assert_eq!(got, want, "{sql}");
    }
    // Over the binary protocol, with bound times.
    let row: mysql_async::Row = c
        .exec_first(
            "SELECT ADDTIME(t, ?), TIMESTAMP(d, ?), SUBTIME(dt, ?) FROM ta WHERE id = ?",
            ("00:00:00.5", "01:00:00", "24:00:00", 1),
        )
        .await
        .unwrap()
        .unwrap();
    use mysql_async::Value as V;
    assert_eq!(
        row.unwrap(),
        [
            V::Time(false, 0, 10, 0, 0, 500_000),
            V::Date(2024, 1, 31, 1, 0, 0, 0),
            V::Date(2024, 1, 30, 23, 59, 59, 0),
        ]
    );
}

#[tokio::test]
async fn interval_results_match_mysql() {
    // An interval's result has MySQL's type and fractional digits, and is
    // sent with exactly those digits: a TIME moved by a time unit is a TIME
    // (it was NULL), by a date unit a DATETIME today; a DATETIME has the most
    // digits of its operand and the interval -- six for a microsecond unit
    // and for a SECOND of text or a DOUBLE, the value's own for a DECIMAL.
    // Before, a fraction was sent with six digits and only when not zero.
    // Generated from MySQL 8.4's answers.
    use mysql_async::consts::ColumnType as T;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE ti (id INT PRIMARY KEY, d DATE, dt DATETIME, dt3 DATETIME(3), t TIME, t2 TIME(2), f DOUBLE, n DECIMAL(5,2))",
        "INSERT INTO ti VALUES (1, '2024-01-31', '2024-01-31 10:00:00', '2024-01-31 10:00:00.125', '10:00:00', '-01:30:00.25', 1.5, 2.5), (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let render = |rows: Vec<mysql_async::Row>| {
        let columns: Vec<(T, u8)> = rows[0]
            .columns_ref()
            .iter()
            .map(|c| (c.column_type(), c.decimals()))
            .collect();
        let values = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::NULL => "NULL".to_string(),
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        (values, columns)
    };
    type Case<'a> = (&'a str, &'a str, Vec<(T, u8)>);
    let cases: Vec<Case> = vec![
        (
            "SELECT TIME '10:00' + INTERVAL 1 HOUR, TIME '10:00:00.5' + INTERVAL 1 SECOND, TIME '10:00:00' + INTERVAL 1.5 SECOND, TIME '10:00:00' + INTERVAL '1.5' SECOND, TIME '10:00:00' + INTERVAL 1 MICROSECOND, TIME '10:00' + INTERVAL '1.5' SECOND_MICROSECOND, TIME '838:59:58' + INTERVAL 1000000 MICROSECOND",
            "11:00:00,10:00:01.5,10:00:01.5,10:00:01.500000,10:00:00.000001,10:00:01.500000,838:59:59.000000",
            vec![
                (T::MYSQL_TYPE_TIME, 0),
                (T::MYSQL_TYPE_TIME, 1),
                (T::MYSQL_TYPE_TIME, 1),
                (T::MYSQL_TYPE_TIME, 6),
                (T::MYSQL_TYPE_TIME, 6),
                (T::MYSQL_TYPE_TIME, 6),
                (T::MYSQL_TYPE_TIME, 6),
            ],
        ),
        (
            "SELECT DATE '2024-01-01' + INTERVAL 1 DAY, DATE '2024-01-01' + INTERVAL 1000000 MICROSECOND, TIMESTAMP '2024-01-01 10:00:00' + INTERVAL 1.5 SECOND, TIMESTAMP '2024-01-01 00:00:00' + INTERVAL 3/2 SECOND, TIMESTAMP '2024-01-01 00:00:00' + INTERVAL 1.5e0 SECOND, DATE_ADD(TIMESTAMP '2024-01-01 10:00:00.5', INTERVAL 1 DAY), TIMESTAMPADD(SECOND, 1.5, TIMESTAMP '2024-01-01 00:00:00'), DATE '2024-01-01' - INTERVAL '1.000000' SECOND_MICROSECOND",
            "2024-01-02,2024-01-01 00:00:01.000000,2024-01-01 10:00:01.5,2024-01-01 00:00:01.5000,2024-01-01 00:00:01.500000,2024-01-02 10:00:00.5,2024-01-01 00:00:01.5,2023-12-31 23:59:59.000000",
            vec![
                (T::MYSQL_TYPE_DATE, 0),
                (T::MYSQL_TYPE_DATETIME, 6),
                (T::MYSQL_TYPE_DATETIME, 1),
                (T::MYSQL_TYPE_DATETIME, 4),
                (T::MYSQL_TYPE_DATETIME, 6),
                (T::MYSQL_TYPE_DATETIME, 1),
                (T::MYSQL_TYPE_DATETIME, 1),
                (T::MYSQL_TYPE_DATETIME, 6),
            ],
        ),
        (
            "SELECT d + INTERVAL f SECOND, dt + INTERVAL n SECOND, dt3 + INTERVAL 1 SECOND, t2 + INTERVAL 1 HOUR, t + INTERVAL n SECOND, d + INTERVAL 1 DAY, TIME '10:00:00' + INTERVAL 1 DAY > '2000-01-01' FROM ti ORDER BY id",
            "2024-01-31 00:00:01.500000,2024-01-31 10:00:02.50,2024-01-31 10:00:01.125,-00:30:00.25,10:00:02.50,2024-02-01,1;NULL,NULL,NULL,NULL,NULL,NULL,1",
            vec![
                (T::MYSQL_TYPE_DATETIME, 6),
                (T::MYSQL_TYPE_DATETIME, 2),
                (T::MYSQL_TYPE_DATETIME, 3),
                (T::MYSQL_TYPE_TIME, 2),
                (T::MYSQL_TYPE_TIME, 2),
                (T::MYSQL_TYPE_DATE, 0),
                (T::MYSQL_TYPE_LONGLONG, 0),
            ],
        ),
        // `SQL_TSI_` units are typed as the plain ones.
        (
            "SELECT TIMESTAMPADD(SQL_TSI_SECOND, 1.5, TIMESTAMP '2024-01-01 00:00:00'), TIMESTAMPADD(SQL_TSI_HOUR, 1, CAST(NULL AS TIME))",
            "2024-01-01 00:00:01.5,NULL",
            vec![(T::MYSQL_TYPE_DATETIME, 1), (T::MYSQL_TYPE_TIME, 0)],
        ),
        // A column of NULLs keeps the type.
        (
            "SELECT t + INTERVAL 1 HOUR, t + INTERVAL 1 DAY, d + INTERVAL 1 DAY, dt3 + INTERVAL 1 MINUTE, TIMESTAMPADD(MICROSECOND, 1, d), CAST(NULL AS DATE) + INTERVAL 1.5 SECOND FROM ti WHERE id = 2",
            "NULL,NULL,NULL,NULL,NULL,NULL",
            vec![
                (T::MYSQL_TYPE_TIME, 0),
                (T::MYSQL_TYPE_DATETIME, 0),
                (T::MYSQL_TYPE_DATE, 0),
                (T::MYSQL_TYPE_DATETIME, 3),
                (T::MYSQL_TYPE_DATETIME, 6),
                (T::MYSQL_TYPE_DATETIME, 1),
            ],
        ),
    ];
    for (sql, want, columns) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!(render(rows), (want.to_string(), columns), "{sql}");
    }
    // Over the binary protocol: the same types and digits.
    use mysql_async::Value as V;
    let stmt = c
        .prep("SELECT t + INTERVAL ? SECOND, d + INTERVAL 1 MICROSECOND, dt3 + INTERVAL 1 DAY, TIME '10:00:00' + INTERVAL 1.5 SECOND FROM ti WHERE id = 1")
        .await
        .unwrap();
    let row: mysql_async::Row = c.exec_first(&stmt, ("1.5",)).await.unwrap().unwrap();
    let columns: Vec<(T, u8)> = row
        .columns_ref()
        .iter()
        .map(|c| (c.column_type(), c.decimals()))
        .collect();
    assert_eq!(
        columns,
        [
            (T::MYSQL_TYPE_TIME, 6),
            (T::MYSQL_TYPE_DATETIME, 6),
            (T::MYSQL_TYPE_DATETIME, 3),
            (T::MYSQL_TYPE_TIME, 1),
        ]
    );
    assert_eq!(
        row.unwrap(),
        [
            V::Time(false, 0, 10, 0, 1, 500_000),
            V::Date(2024, 1, 31, 0, 0, 0, 1),
            V::Date(2024, 2, 1, 10, 0, 0, 125_000),
            V::Time(false, 0, 10, 0, 1, 500_000),
        ]
    );
    // A query planned once for its shape names its columns with its own
    // values: `DATE '2024-01-01' + INTERVAL ?1 DAY` was the name.
    for _ in 0..2 {
        let rows: Vec<mysql_async::Row> = c
            .query("SELECT 7, DATE '2024-01-01' + INTERVAL 5 DAY, CONCAT('?1', TIME '10:00')")
            .await
            .unwrap();
        let names: Vec<String> = rows[0]
            .columns_ref()
            .iter()
            .map(|c| c.name_str().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "7",
                "DATE '2024-01-01' + INTERVAL 5 DAY",
                "CONCAT('?1', TIME '10:00')"
            ]
        );
    }
    // An alias the query wrote keeps its text, `?1` and all, as in MySQL.
    let name_of = |rows: &[mysql_async::Row]| -> Vec<String> {
        rows[0]
            .columns_ref()
            .iter()
            .map(|c| c.name_str().into_owned())
            .collect()
    };
    for _ in 0..2 {
        let rows: Vec<mysql_async::Row> = c
            .query("SELECT 7 AS `x ?1`, DATE '2024-01-01' AS `y ?1`, DATE '2024-01-01' + INTERVAL 5 DAY")
            .await
            .unwrap();
        assert_eq!(
            name_of(&rows),
            ["x ?1", "y ?1", "DATE '2024-01-01' + INTERVAL 5 DAY"]
        );
    }
    let rows: Vec<mysql_async::Row> = c
        .exec("SELECT ? AS `n ?2`, TIME '10:00' + INTERVAL ? HOUR", (5, 5))
        .await
        .unwrap();
    assert_eq!(name_of(&rows), ["n ?2", "TIME '10:00' + INTERVAL ? HOUR"]);

    // An interval over an operand that is neither a date nor a time -- text,
    // a VARCHAR, a number, NULL, a user variable -- is text in MySQL 8.4.3:
    // a STRING 29 characters (116 bytes) wide with 31 decimals, in
    // utf8mb4_0900_ai_ci, without the BINARY flag, whose text is a date's or
    // a datetime's. It was a DATE or DATETIME, which a binary-protocol client
    // read as a date. `MAX(v) + INTERVAL 1 DAY` was typed a DOUBLE, and its
    // date took the connection. Grouped through a temporary table, as MySQL
    // groups an unindexed column, it is a VAR_STRING with no decimals.
    for sql in [
        "CREATE TABLE tv (id INT PRIMARY KEY, v VARCHAR(30), vd VARCHAR(30), i INT, d DATE, t TIME)",
        "INSERT INTO tv VALUES (1, '2024-01-31', '2024-01-31 10:00:00', 20240131, '2024-01-31', '10:00:00'), (2, NULL, NULL, NULL, NULL, NULL)",
        "SET @u = '2024-01-31'",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    type Meta = (T, u32, u8, u16, u16);
    let meta = |rows: &[mysql_async::Row]| -> Vec<Meta> {
        rows[0]
            .columns_ref()
            .iter()
            .map(|c| {
                (
                    c.column_type(),
                    c.column_length(),
                    c.decimals(),
                    c.character_set(),
                    c.flags().bits(),
                )
            })
            .collect()
    };
    let text: Meta = (T::MYSQL_TYPE_STRING, 116, 31, 255, 0);
    let varchar: Meta = (T::MYSQL_TYPE_VAR_STRING, 116, 0, 255, 0);
    let date: Meta = (T::MYSQL_TYPE_DATE, 10, 0, 63, 128);
    let cases: Vec<(&str, &str, Vec<Meta>)> = vec![
        (
            "SELECT '2024-01-31' + INTERVAL 1 DAY, '2024-01-31' + INTERVAL 1 HOUR, DATE_ADD(v, INTERVAL 1 MONTH), DATE_SUB(vd, INTERVAL 1 MICROSECOND), ADDDATE(i, 1), SUBDATE(@u, INTERVAL '1:1' MINUTE_SECOND), TIMESTAMPADD(SECOND, 1.5, v), NULL + INTERVAL 1 DAY, 'abc' + INTERVAL 1 DAY, d + INTERVAL 1 DAY, t + INTERVAL 1 HOUR FROM tv ORDER BY id",
            "2024-02-01,2024-01-31 01:00:00,2024-02-29,2024-01-31 09:59:59.999999,2024-02-01,2024-01-30 23:58:59,2024-01-31 00:00:01.500000,NULL,NULL,2024-02-01,11:00:00;2024-02-01,2024-01-31 01:00:00,NULL,NULL,NULL,2024-01-30 23:58:59,NULL,NULL,NULL,NULL,NULL",
            [
                vec![text; 9],
                vec![date, (T::MYSQL_TYPE_TIME, 10, 0, 63, 128)],
            ]
            .concat(),
        ),
        (
            "SELECT MAX(v) + INTERVAL 1 DAY, MAX(d) + INTERVAL 1 DAY, MAX(v + INTERVAL 1 HOUR) FROM tv",
            "2024-02-01,2024-02-01,2024-01-31 01:00:00",
            vec![text, date, text],
        ),
        (
            "SELECT v + INTERVAL 1 DAY FROM tv GROUP BY v ORDER BY v",
            "NULL;2024-02-01",
            vec![varchar],
        ),
    ];
    for (sql, want, columns) in cases {
        let rows: Vec<mysql_async::Row> =
            c.query(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got_meta = meta(&rows);
        assert_eq!(
            (render(rows).0, got_meta),
            (want.to_string(), columns),
            "{sql}"
        );
    }
    // Beside a window, through a temporary table too.
    let sql = "SELECT ROW_NUMBER() OVER (ORDER BY id), v + INTERVAL 1 DAY FROM tv";
    let rows: Vec<mysql_async::Row> = c.query(sql).await.unwrap();
    assert_eq!(meta(&rows)[1], varchar, "{sql}");
    assert_eq!(render(rows).0, "1,2024-02-01;2,NULL", "{sql}");
    // Over the binary protocol the text is sent as text; a parameter an
    // interval moves is typed by its value, as MySQL types it there, a DATE.
    let rows: Vec<mysql_async::Row> = c
        .exec(
            "SELECT v + INTERVAL ? DAY, '2024-01-31' + INTERVAL 1 HOUR, d + INTERVAL 1 DAY, ? + INTERVAL 1 DAY FROM tv WHERE id = ?",
            (1, "2024-01-31", 1),
        )
        .await
        .unwrap();
    assert_eq!(meta(&rows), [text, text, date, date]);
    // Named as MySQL names it, with `?` for the parameter.
    assert_eq!(name_of(&rows)[3], "? + INTERVAL 1 DAY");
    assert_eq!(
        rows.into_iter().next().unwrap().unwrap(),
        [
            V::Bytes(b"2024-02-01".to_vec()),
            V::Bytes(b"2024-01-31 01:00:00".to_vec()),
            V::Date(2024, 2, 1, 0, 0, 0, 0),
            V::Date(2024, 2, 1, 0, 0, 0, 0),
        ]
    );
    // An interval over `LAST_DAY()` or `DATE()` of an aggregate is a DATE;
    // it was text.
    let sql = "SELECT LAST_DAY(MAX(d)) + INTERVAL 1 DAY, DATE(MAX(d)) + INTERVAL 1 DAY FROM tv";
    let rows: Vec<mysql_async::Row> = c.query(sql).await.unwrap();
    assert_eq!(meta(&rows), [date, date], "{sql}");
    assert_eq!(render(rows).0, "2024-02-01,2024-02-01", "{sql}");
    // The text is one value with the same text from elsewhere: a UNION
    // keeps one row, as MySQL does. It kept the date and the text.
    let sql = "SELECT v + INTERVAL 1 DAY FROM tv WHERE id = 1 UNION SELECT '2024-02-01'";
    let rows: Vec<mysql_async::Row> = c.query(sql).await.unwrap();
    assert_eq!(render(rows).0, "2024-02-01", "{sql}");
    // A procedure's DATE parameter and variable are DATEs, and an interval
    // over one is a DATE; they were put into the statement as text.
    c.query_drop(
        "CREATE PROCEDURE tvp(IN p DATE) BEGIN DECLARE d DATE DEFAULT '2024-01-31'; \
         SELECT d + INTERVAL 1 DAY, p + INTERVAL 1 DAY, DATE_ADD(p, INTERVAL 1 MONTH); END",
    )
    .await
    .unwrap();
    let mut result = c.query_iter("CALL tvp('2024-03-31')").await.unwrap();
    let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
    result.drop_result().await.unwrap();
    assert_eq!(meta(&rows), [date, date, date]);
    assert_eq!(render(rows).0, "2024-02-01,2024-04-01,2024-04-30");
}

#[tokio::test]
async fn timediff_matches_mysql() {
    // TIMEDIFF(a, b), which was an unknown function (1235): `a - b` as a
    // TIME, clipped to 838:59:59. Both are read as dates when either is a
    // DATE or DATETIME, and as times otherwise, and must then be of one kind:
    // a time and a datetime, a DATE and a DATETIME, or a TIME and a date are
    // NULL. Generated from MySQL 8.4's answers; rows as `a,b;c,d`, `E<code>`
    // for an error.
    let cases: &[(&str, &str)] = &[
        ("SELECT TIMEDIFF('10:00:00', '08:30:00'), TIMEDIFF('08:30:00', '10:00:00'), TIMEDIFF('-10:00:00', '08:00:00'), TIMEDIFF('-10:00:00', '-08:00:00'), TIMEDIFF('1 02:00:00', '03:00:00')", "01:30:00,-01:30:00,-18:00:00,-02:00:00,23:00:00"),
        ("SELECT TIMEDIFF('2024-01-02 10:00:00', '2024-01-01 08:30:00'), TIMEDIFF('2024-01-01 08:30:00', '2024-01-02 10:00:00'), TIMEDIFF('2024-03-01 00:00:00', '2024-01-01 00:00:00'), TIMEDIFF('800:00:00', '-100:00:00')", "25:30:00,-25:30:00,838:59:59,838:59:59"),
        ("SELECT TIMEDIFF('2024-01-02 10:00:00', '08:30:00'), TIMEDIFF('10:00:00', '2024-01-02 08:30:00'), TIMEDIFF('2024-01-02', '2024-01-01'), TIMEDIFF('abc', '01:00:00'), TIMEDIFF('01:00:00', NULL), TIMEDIFF('10:00', '1e1')", "NULL,NULL,00:00:00,NULL,NULL,NULL"),
        ("SELECT TIMEDIFF('10:00:00.5', '08:30:00.25'), TIMEDIFF('10:00:00', '08:30:00.123456789'), TIMEDIFF(1.5, 0.25), TIMEDIFF(TIME '10:00:00.5', TIME '01:00:00')", "01:30:00.25,01:29:59.876543,00:00:01.25,09:00:00.5"),
        ("SELECT TIMEDIFF(100, 30), TIMEDIFF(20240102030405, 20240101030405), TIMEDIFF(20240102030405, 30405)", "00:00:30,24:00:00,NULL"),
        ("SELECT TIMEDIFF(dt, dt3), TIMEDIFF(dt, d), TIMEDIFF(d, d), TIMEDIFF(t, t6), TIMEDIFF(t, dt), TIMEDIFF(dt, t) FROM tdf ORDER BY id", "-00:00:00.123,NULL,00:00:00,11:30:00.500000,NULL,NULL;NULL,NULL,NULL,NULL,NULL,NULL"),
        ("SELECT TIMEDIFF(dt, '2024-01-01 00:00:00'), TIMEDIFF(t, '01:00:00'), TIMEDIFF(s, dt), TIMEDIFF(n, 30), TIMEDIFF(t, n), TIMEDIFF(d, '2024-01-30'), TIMEDIFF(d, '2024-01-30 00:00:00') FROM tdf ORDER BY id", "743:59:59,09:00:00,706:00:01.000000,00:00:30,09:59:00,24:00:00,NULL;NULL,NULL,NULL,NULL,NULL,NULL,NULL"),
        ("SELECT TIMEDIFF(CAST('2024-01-02' AS DATE), CAST('2024-01-01' AS DATE)), TIMEDIFF(DATE '2024-01-02', TIMESTAMP '2024-01-01 00:00:00'), TIMEDIFF(NOW(), NOW())", "24:00:00,NULL,00:00:00"),
        ("SELECT TIMEDIFF('10:00:00', '08:30:00') + 0, TIME_TO_SEC(TIMEDIFF('10:00:00', '08:30:00')), HOUR(TIMEDIFF('2024-01-10 00:00:00', '2024-01-01 00:00:00'))", "13000,5400,216"),
        ("SELECT id FROM tdf WHERE TIMEDIFF(dt, '2024-01-31 00:00:00') > '12:00:00'", "1"),
        ("SELECT TIMEDIFF('1')", "E1582"),
        ("SELECT TIMEDIFF('1', '2', '3')", "E1582"),
    ];
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE tdf (id INT PRIMARY KEY, d DATE, dt DATETIME, dt3 DATETIME(3), t TIME, t6 TIME(6), s VARCHAR(40), n INT)",
        "INSERT INTO tdf VALUES (1, '2024-01-31', '2024-01-31 23:59:59', '2024-01-31 23:59:59.123', '10:00:00', '-01:30:00.5', '2024-03-01 10:00:00', 100)",
        "INSERT INTO tdf VALUES (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, want) in cases {
        let got = match c.query::<mysql_async::Row, _>(*sql).await {
            Err(mysql_async::Error::Server(e)) => format!("E{}", e.code),
            Err(e) => panic!("{sql}: {e}"),
            Ok(rows) => rows
                .into_iter()
                .map(|row| {
                    row.unwrap()
                        .into_iter()
                        .map(|v| match v {
                            mysql_async::Value::NULL => "NULL".to_string(),
                            mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                            other => format!("{other:?}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect::<Vec<_>>()
                .join(";"),
        };
        assert_eq!(got, *want, "{sql}");
    }
    // A TIME with the digits of its most precise argument, a column of
    // NULLs included.
    use mysql_async::consts::ColumnType as T;
    let rows: Vec<mysql_async::Row> = c
        .query("SELECT TIMEDIFF(dt, dt3), TIMEDIFF(t, t6), TIMEDIFF('abc', '1'), TIMEDIFF(t, dt) FROM tdf WHERE id = 1")
        .await
        .unwrap();
    let got: Vec<_> = rows[0]
        .columns_ref()
        .iter()
        .map(|c| (c.column_type(), c.decimals()))
        .collect();
    assert_eq!(
        got,
        [
            (T::MYSQL_TYPE_TIME, 3),
            (T::MYSQL_TYPE_TIME, 6),
            (T::MYSQL_TYPE_TIME, 6),
            (T::MYSQL_TYPE_TIME, 0)
        ]
    );
}

#[tokio::test]
async fn dates_and_times_are_binary_as_in_mysql() {
    // MySQL describes every DATE, DATETIME, TIMESTAMP and TIME -- a column, a
    // cast, a literal, a date function -- with the BINARY flag and the binary
    // charset; COALESCE, IFNULL, IF, NULLIF, CASE, GREATEST and LEAST over
    // one it describes as text, in utf8mb4 and without the flag. Elyra set
    // the flag on none.
    use mysql_async::consts::ColumnFlags as F;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE tb (id INT PRIMARY KEY, d DATE NOT NULL, dt DATETIME(3), ts TIMESTAMP NULL, t TIME, s VARCHAR(10), y YEAR)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO tb VALUES (1, '2024-01-01', '2024-01-01 10:00:00', '2024-01-01 10:00:00', '10:00:00', 'a', 2024)")
        .await
        .unwrap();
    let binary = [
        "d",
        "dt",
        "ts",
        "t",
        "CAST('2024-01-01' AS DATE)",
        "DATE '2024-01-01'",
        "TIME '10:00:00'",
        "NOW()",
        "DATE_ADD(d, INTERVAL 1 DAY)",
        "d + INTERVAL 1 DAY",
        "DATE(dt)",
        "TIMEDIFF(t, t)",
        "ADDTIME(t, '1')",
        "DATE(COALESCE(d, d))",
        "MAX(dt)",
    ];
    let text = [
        "COALESCE(d, d)",
        "IFNULL(dt, dt)",
        "IF(id = 1, d, d)",
        "CASE WHEN id = 1 THEN t END",
        "GREATEST(d, d)",
        "LEAST(dt, dt)",
    ];
    for (expressions, is_binary) in [(&binary[..], true), (&text[..], false)] {
        for e in expressions {
            let sql = if e.starts_with("MAX(") {
                format!("SELECT {e} FROM tb")
            } else {
                format!("SELECT {e} FROM tb WHERE id = 1")
            };
            let rows: Vec<mysql_async::Row> = c.query(&sql).await.unwrap();
            let column = &rows[0].columns_ref()[0];
            assert_eq!(column.flags().contains(F::BINARY_FLAG), is_binary, "{e}");
            assert_eq!(
                column.character_set(),
                if is_binary { 63 } else { 255 },
                "{e}"
            );
        }
    }
    // Other types keep theirs: text is not BINARY, a YEAR is UNSIGNED
    // ZEROFILL.
    let rows: Vec<mysql_async::Row> = c.query("SELECT s, y FROM tb").await.unwrap();
    let columns = rows[0].columns_ref();
    assert!(!columns[0].flags().contains(F::BINARY_FLAG));
    assert!(!columns[1].flags().contains(F::BINARY_FLAG));
    assert!(columns[1].flags().contains(F::ZEROFILL_FLAG));
}

#[tokio::test]
async fn columns_are_named_as_written() {
    // MySQL names an unaliased select item by its text and a string literal by
    // its value. Elyra resolves NOW(), DATABASE(), USER() and the like to
    // literals before running a query, and named the column after the literal:
    // `CAST('2026-12-01 10:00:00' AS DATETIME)`, `'shop'`, `'abc'`.
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE nt (id INT PRIMARY KEY, a INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO nt VALUES (1, 2)").await.unwrap();
    c.query_drop("CREATE VIEW nv AS SELECT NOW(), USER(), 'abc', DATABASE()")
        .await
        .unwrap();
    let cases: &[(&str, &[&str])] = &[
        (
            "SELECT NOW(), now(), CURDATE(), CURTIME(), UTC_TIMESTAMP()",
            &[
                "NOW()",
                "now()",
                "CURDATE()",
                "CURTIME()",
                "UTC_TIMESTAMP()",
            ],
        ),
        (
            "SELECT CURRENT_TIMESTAMP, CURRENT_DATE, LOCALTIME, utc_date(), UNIX_TIMESTAMP()",
            &[
                "CURRENT_TIMESTAMP",
                "CURRENT_DATE",
                "LOCALTIME",
                "utc_date()",
                "UNIX_TIMESTAMP()",
            ],
        ),
        (
            "SELECT DATABASE(), USER(), CURRENT_USER, CONNECTION_ID(), LAST_INSERT_ID()",
            &[
                "DATABASE()",
                "USER()",
                "CURRENT_USER",
                "CONNECTION_ID()",
                "LAST_INSERT_ID()",
            ],
        ),
        (
            "SELECT 'abc', 'it''s', '', _utf8mb4'u', 1, 1 || 0, NOW() + 0, (SELECT NOW())",
            &[
                "abc",
                "it's",
                "",
                "u",
                "1",
                "1 || 0",
                "NOW() + 0",
                "(SELECT NOW())",
            ],
        ),
        (
            "SELECT a, COUNT(*), CURDATE(), NOW() AS n FROM nt GROUP BY a",
            &["a", "COUNT(*)", "CURDATE()", "n"],
        ),
        (
            "SELECT nt.id, CURDATE(), 'x' FROM nt WHERE id = 1",
            &["id", "CURDATE()", "x"],
        ),
        (
            "SELECT d.`NOW()`, d.`USER()`, d.abc FROM (SELECT NOW(), USER(), 'abc') d",
            &["NOW()", "USER()", "abc"],
        ),
        ("SELECT DATABASE() UNION ALL SELECT 'x'", &["DATABASE()"]),
        (
            "SELECT * FROM nv",
            &["NOW()", "USER()", "abc", "DATABASE()"],
        ),
        (
            "SELECT abc, `USER()` FROM nv WHERE abc = 'abc'",
            &["abc", "USER()"],
        ),
    ];
    for (sql, names) in cases {
        let rows: Vec<mysql_async::Row> = c.query(*sql).await.unwrap();
        let got: Vec<String> = rows[0]
            .columns_ref()
            .iter()
            .map(|c| c.name_str().into_owned())
            .collect();
        assert_eq!(got, *names, "{sql}");
        // The same names over the binary protocol.
        let rows: Vec<mysql_async::Row> = c.exec(*sql, ()).await.unwrap();
        let got: Vec<String> = rows[0]
            .columns_ref()
            .iter()
            .map(|c| c.name_str().into_owned())
            .collect();
        assert_eq!(got, *names, "prepared: {sql}");
    }
    // A view's columns, and a table created from a query, are named alike.
    let names: Vec<String> = c
        .query(
            "SELECT column_name FROM information_schema.columns \
             WHERE table_name = 'nv' ORDER BY ordinal_position",
        )
        .await
        .unwrap();
    assert_eq!(names, ["NOW()", "USER()", "abc", "DATABASE()"]);
    c.query_drop("CREATE TABLE nc AS SELECT CURDATE(), 'abc'")
        .await
        .unwrap();
    let rows: Vec<mysql_async::Row> = c.query("SELECT * FROM nc").await.unwrap();
    let got: Vec<String> = rows[0]
        .columns_ref()
        .iter()
        .map(|c| c.name_str().into_owned())
        .collect();
    assert_eq!(got, ["CURDATE()", "abc"]);
}

#[tokio::test]
async fn pipes_in_views_and_tables_mean_what_they_meant() {
    // `||` is OR by default and CONCAT under PIPES_AS_CONCAT, fixed when MySQL
    // parses the statement: a view, a CHECK, a generated column and CREATE
    // TABLE ... AS SELECT keep the meaning of the mode they were created in.
    // Elyra gave `||` its meaning only in SELECT, INSERT, UPDATE and DELETE,
    // and every stored one concatenated: a view's `1 || 0` was '10', and
    // `CHECK (a || b)` let (0, 0) in.
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE VIEW pv AS SELECT 1 || 0 AS o, 'a' || 'b', 0 || NULL AS n",
        "CREATE TABLE pk (a INT, b INT, CHECK (a || b))",
        "CREATE TABLE pd (a INT, g INT AS (a || 0))",
        "INSERT INTO pd (a) VALUES (5)",
        "CREATE TABLE pt AS SELECT 1 || 0, 'x' AS s",
        "SET SESSION sql_mode = CONCAT(@@sql_mode, ',PIPES_AS_CONCAT')",
        "CREATE VIEW pc AS SELECT 1 || 0 AS o, 'a' || 'b' AS s",
    ] {
        c.query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    // Each view keeps its meaning in either mode.
    for mode in ["", "DEFAULT"] {
        if !mode.is_empty() {
            c.query_drop(format!("SET SESSION sql_mode = {mode}"))
                .await
                .unwrap();
        }
        let row: (Option<i64>, Option<i64>, Option<i64>) =
            c.query_first("SELECT * FROM pv").await.unwrap().unwrap();
        assert_eq!(row, (Some(1), Some(0), None), "{mode}");
        let row: (String, String) = c.query_first("SELECT * FROM pc").await.unwrap().unwrap();
        assert_eq!(row, ("10".to_string(), "ab".to_string()), "{mode}");
    }
    // A view's columns keep the names it wrote.
    let rows: Vec<mysql_async::Row> = c.query("SELECT * FROM pv").await.unwrap();
    let names: Vec<String> = rows[0]
        .columns_ref()
        .iter()
        .map(|c| c.name_str().into_owned())
        .collect();
    assert_eq!(names, ["o", "'a' || 'b'", "n"]);
    let err = c
        .query_drop("INSERT INTO pk VALUES (0, 0)")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("pk_chk_1"), "{err}");
    c.query_drop("INSERT INTO pk VALUES (1, 0)").await.unwrap();
    let g: Option<i64> = c.query_first("SELECT g FROM pd").await.unwrap();
    assert_eq!(g, Some(1));
    let rows: Vec<mysql_async::Row> = c.query("SELECT * FROM pt").await.unwrap();
    assert_eq!(rows[0].columns_ref()[0].name_str(), "1 || 0");
    assert_eq!(rows[0].get::<i64, _>(0), Some(1));
}

/// The tables of a report from a Laravel application moved to a Rust
/// driver (`mysql_async`), which runs every query as a server-side prepared
/// statement: an order may have no customer.
async fn orders_and_customers(c: &mut mysql_async::Conn) {
    for sql in [
        "CREATE TABLE zz_customers (id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, \
         name VARCHAR(100) NOT NULL, city VARCHAR(100) NULL)",
        "CREATE TABLE zz_orders (id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, \
         customer_id BIGINT UNSIGNED NULL, due_date DATE NOT NULL, total DECIMAL(12,2) NOT NULL)",
        "INSERT INTO zz_customers (name, city) VALUES ('Acme', NULL)",
        "INSERT INTO zz_orders (customer_id, due_date, total) VALUES \
         (1, '2026-12-01', 100.00), (NULL, '2026-12-02', 50.00)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
}

#[tokio::test]
async fn outer_joins_are_nullable_over_the_binary_protocol() {
    // A NOT NULL column on the side an outer join can leave without a row
    // kept its NOT_NULL flag, and the binary-protocol writer, sent a NULL in
    // it, closed the connection ("given NULL value for NOT NULL column").
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    orders_and_customers(&mut c).await;
    let cases: &[(&str, &[bool])] = &[
        (
            "SELECT zz_customers.name FROM zz_orders LEFT JOIN zz_customers \
             ON zz_customers.id = zz_orders.customer_id ORDER BY zz_orders.id",
            &[false],
        ),
        (
            "SELECT o.due_date, c.name FROM zz_customers c RIGHT JOIN zz_orders o \
             ON c.id = o.customer_id ORDER BY o.id",
            &[true, false],
        ),
        (
            "SELECT o.id, c.name, c2.name FROM zz_orders o LEFT JOIN zz_customers c \
             ON c.id = o.customer_id JOIN zz_customers c2 ON c2.id = 1 ORDER BY o.id",
            &[true, false, true],
        ),
        (
            "SELECT d.name FROM zz_orders o LEFT JOIN (SELECT id, name FROM zz_customers) d \
             ON d.id = o.customer_id ORDER BY o.id",
            &[false],
        ),
        (
            "SELECT x.name FROM (SELECT c.name FROM zz_orders o LEFT JOIN zz_customers c \
             ON c.id = o.customer_id ORDER BY o.id) x",
            &[false],
        ),
        (
            "SELECT name FROM zz_customers UNION ALL SELECT c.name FROM zz_orders o \
             LEFT JOIN zz_customers c ON c.id = o.customer_id",
            &[false],
        ),
    ];
    for (sql, not_null) in cases {
        let rows: Vec<mysql_async::Row> = c
            .exec(*sql, ())
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        let flags: Vec<bool> = rows[0]
            .columns_ref()
            .iter()
            .map(|c| c.flags().contains(MySqlColumnFlags::NOT_NULL_FLAG))
            .collect();
        assert_eq!(flags, *not_null, "{sql}");
        assert!(
            rows.iter().any(|r| r.as_ref(rows[0].len() - 1).is_some()),
            "{sql}"
        );
    }
    let names: Vec<Option<String>> = c
        .exec(
            "SELECT zz_customers.name FROM zz_orders LEFT JOIN zz_customers \
             ON zz_customers.id = zz_orders.customer_id ORDER BY zz_orders.id",
            (),
        )
        .await
        .unwrap();
    assert_eq!(names, [Some("Acme".to_string()), None]);
}

#[tokio::test]
async fn correlated_subqueries_keep_column_types() {
    // Beside a correlated subquery in the select list, DATE and DECIMAL
    // columns -- and the subquery's own SUM() or MAX() -- were sent as
    // VAR_STRING, which a typed client cannot decode as a date or an amount.
    use mysql_async::consts::ColumnType as T;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    orders_and_customers(&mut c).await;
    let cases: &[(&str, &[T])] = &[
        (
            "SELECT zz_orders.due_date, (SELECT SUM(o2.total) FROM zz_orders AS o2 \
             WHERE o2.customer_id = zz_orders.id) AS c FROM zz_orders WHERE zz_orders.id = 1",
            &[T::MYSQL_TYPE_DATE, T::MYSQL_TYPE_NEWDECIMAL],
        ),
        (
            "SELECT zz_orders.total, (SELECT COUNT(*) FROM zz_customers AS c \
             WHERE c.id = zz_orders.customer_id) AS n FROM zz_orders WHERE zz_orders.id = 1",
            &[T::MYSQL_TYPE_NEWDECIMAL, T::MYSQL_TYPE_LONGLONG],
        ),
        (
            "SELECT COALESCE((SELECT SUM(o2.total) FROM zz_orders AS o2 \
             WHERE o2.id = zz_orders.id), 0) AS s FROM zz_orders",
            &[T::MYSQL_TYPE_NEWDECIMAL],
        ),
        (
            "SELECT (SELECT -SUM(o2.total) FROM zz_orders AS o2 WHERE o2.id = zz_orders.id) AS s \
             FROM zz_orders",
            &[T::MYSQL_TYPE_NEWDECIMAL],
        ),
        (
            "SELECT o.total - (SELECT SUM(o2.total) FROM zz_orders o2 WHERE o2.id = o.id) AS d, \
             (SELECT MAX(o2.due_date) FROM zz_orders o2 WHERE o2.id = o.id) AS md FROM zz_orders o",
            &[T::MYSQL_TYPE_NEWDECIMAL, T::MYSQL_TYPE_DATE],
        ),
        // A join and a correlated subquery, as a query builder writes them.
        (
            "SELECT zz_orders.id, zz_orders.due_date, zz_orders.total, zz_customers.name, \
             COALESCE((SELECT -SUM(o2.total) FROM zz_orders AS o2 \
             WHERE o2.customer_id = zz_orders.id AND o2.id NOT IN (5, 6)), 0) AS credited \
             FROM zz_orders LEFT JOIN zz_customers ON zz_customers.id = zz_orders.customer_id \
             ORDER BY zz_orders.id",
            &[
                T::MYSQL_TYPE_LONGLONG,
                T::MYSQL_TYPE_DATE,
                T::MYSQL_TYPE_NEWDECIMAL,
                T::MYSQL_TYPE_VAR_STRING,
                T::MYSQL_TYPE_NEWDECIMAL,
            ],
        ),
    ];
    for (sql, types) in cases {
        let rows: Vec<mysql_async::Row> = c
            .exec(*sql, ())
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        let got: Vec<T> = rows[0]
            .columns_ref()
            .iter()
            .map(|c| c.column_type())
            .collect();
        assert_eq!(got, *types, "{sql}");
    }
    // The values decode as the types say.
    let row: (mysql_async::Value, String, String) = c
        .exec_first(
            "SELECT zz_orders.due_date, zz_orders.total, (SELECT SUM(o2.total) FROM zz_orders AS o2 \
             WHERE o2.customer_id = zz_orders.id) AS c FROM zz_orders WHERE zz_orders.id = 1",
            (),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.0, mysql_async::Value::Date(2026, 12, 1, 0, 0, 0, 0));
    assert_eq!((row.1.as_str(), row.2.as_str()), ("100.00", "100.00"));
}

#[tokio::test]
async fn multi_statements_run_each_statement_and_answer_each() {
    // `SET FOREIGN_KEY_CHECKS = 0; DROP TABLE a, b`, as Laravel's
    // migrate:fresh sends it, was read as one SET whose assignments ran on
    // into the DROP (1064). Any query of several statements answered with
    // the first statement's result only, and one starting with SET ran
    // nothing after it.
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE zz_drop_a (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop(
        "CREATE TABLE zz_drop_b (id INT PRIMARY KEY, a_id INT, \
         FOREIGN KEY (a_id) REFERENCES zz_drop_a (id))",
    )
    .await
    .unwrap();
    c.query_drop("SET FOREIGN_KEY_CHECKS = 0; DROP TABLE zz_drop_a, zz_drop_b")
        .await
        .unwrap();
    let left: Vec<String> = c.query("SHOW TABLES LIKE 'zz_drop%'").await.unwrap();
    assert!(left.is_empty(), "{left:?}");

    // A result per statement, in order.
    let mut result = c
        .query_iter("SET @a = 1; SET @b = 2, @c = 3; SELECT @a, @b, @c; SELECT 4")
        .await
        .unwrap();
    let mut sets = Vec::new();
    while !result.is_empty() {
        let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
        sets.push(
            rows.iter()
                .map(|r| {
                    (0..r.len())
                        .map(|i| r.get::<i64, _>(i).unwrap())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>(),
        );
    }
    drop(result);
    assert_eq!(
        sets,
        [vec![], vec![], vec![vec![1, 2, 3]], vec![vec![4]]],
        "result sets"
    );

    // An error is the last result: the statements after it do not run.
    let mut result = c
        .query_iter("SELECT 1; SELECT * FROM zz_nope; SET @after = 1")
        .await
        .unwrap();
    let first: Vec<i64> = result.collect().await.unwrap();
    assert_eq!(first, [1]);
    assert!(result.collect::<mysql_async::Row>().await.is_err());
    drop(result);
    let after: Option<Option<i64>> = c.query_first("SELECT @after").await.unwrap();
    assert_eq!(after, Some(None));

    // A procedure's body keeps its own `;`.
    c.query_drop("CREATE PROCEDURE zz_p() BEGIN SELECT 1; SELECT 2; END")
        .await
        .unwrap();
}

#[tokio::test]
async fn insert_row_alias_names_the_incoming_row() {
    // MySQL 8.0.19's `INSERT ... VALUES (...) AS new ON DUPLICATE KEY UPDATE
    // c = new.c`, which replaces the deprecated `VALUES(c)` and is what
    // Laravel writes for every upsert -- its database session and cache
    // stores among them. The alias was ignored, and `new.c` an unknown
    // column (1054), so every request with database sessions failed.
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE sessions (id VARCHAR(255) PRIMARY KEY, user_id BIGINT UNSIGNED NULL, \
         ip_address VARCHAR(45) NULL, payload LONGTEXT NOT NULL, last_activity INT NOT NULL)",
    )
    .await
    .unwrap();
    let upsert = "insert into `sessions` (`user_id`, `ip_address`, `payload`, `last_activity`, \
                  `id`) values (null, ?, ?, ?, ?) as `excluded` on duplicate key update \
                  `user_id` = `excluded`.`user_id`, `ip_address` = `excluded`.`ip_address`, \
                  `payload` = `excluded`.`payload`, `last_activity` = `excluded`.`last_activity`";
    // As in MySQL: 1 for a new row, 2 for a changed one, 0 for no change.
    for (args, affected) in [
        (("127.0.0.1", "p1", 100, "s1"), 1),
        (("10.0.0.1", "p2", 200, "s1"), 2),
        (("10.0.0.1", "p2", 200, "s1"), 0),
    ] {
        c.exec_drop(upsert, args).await.unwrap();
        assert_eq!(c.affected_rows(), affected, "{args:?}");
    }
    let row: Option<(String, String, i64)> = c
        .query_first("SELECT ip_address, payload, last_activity FROM sessions WHERE id = 's1'")
        .await
        .unwrap();
    assert_eq!(row, Some(("10.0.0.1".into(), "p2".into(), 200)));

    // Column aliases name the inserted columns, also bare; the table's own
    // value is the table's name. `INSERT ... SET` takes the alias too.
    c.exec_drop(
        "INSERT INTO sessions (id, payload, last_activity) VALUES (?, ?, ?) AS n(i, pl, la) \
         ON DUPLICATE KEY UPDATE last_activity = sessions.last_activity + n.la, \
         payload = CONCAT(pl, '!')",
        ("s1", "x", 1),
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO sessions SET id = 's2', payload = 'q', last_activity = 5 AS r \
         ON DUPLICATE KEY UPDATE last_activity = r.last_activity",
    )
    .await
    .unwrap();
    let rows: Vec<(String, String, i64)> = c
        .query("SELECT id, payload, last_activity FROM sessions ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        rows,
        [
            ("s1".into(), "x!".into(), 201),
            ("s2".into(), "q".into(), 5)
        ]
    );

    // MySQL's errors: a column the row does not have, a bare name that
    // both the table and the row have, a wrong number of column aliases,
    // and an alias that is the table's own name.
    for (sql, code) in [
        (
            "INSERT INTO sessions (id, payload) VALUES ('s9', 'p') AS n \
             ON DUPLICATE KEY UPDATE last_activity = n.last_activity",
            1054,
        ),
        (
            "INSERT INTO sessions (id, payload, last_activity) VALUES ('s1', 'p', 1) AS n \
             ON DUPLICATE KEY UPDATE last_activity = n.last_activity + last_activity",
            1052,
        ),
        (
            "INSERT INTO sessions (id, payload, last_activity) VALUES ('s9', 'p', 1) AS n(a) \
             ON DUPLICATE KEY UPDATE last_activity = a",
            1353,
        ),
        (
            "INSERT INTO sessions (id, payload, last_activity) VALUES ('s9', 'p', 1) AS sessions \
             ON DUPLICATE KEY UPDATE last_activity = sessions.last_activity",
            1066,
        ),
    ] {
        match c.query_drop(sql).await {
            Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, code, "{sql}: {e}"),
            other => panic!("{sql}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn returning_is_refused_as_mysql_refuses_it() {
    // MySQL has no `INSERT/REPLACE/UPDATE/DELETE ... RETURNING`; it is a
    // syntax error there. It was accepted and the clause ignored: the row
    // was written and none came back, so a client that asked for the new
    // id got neither the row nor an error.
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE zz_r (id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, \
         name VARCHAR(50) NOT NULL)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO zz_r (name) VALUES ('kept')")
        .await
        .unwrap();
    for sql in [
        "INSERT INTO zz_r (name) VALUES ('a') RETURNING id",
        "INSERT INTO zz_r (name) SELECT 'b' RETURNING id, name",
        "REPLACE INTO zz_r (id, name) VALUES (1, 'c') RETURNING *",
        "UPDATE zz_r SET name = 'd' RETURNING id",
        "DELETE FROM zz_r WHERE id = 1 RETURNING id",
    ] {
        for prepared in [false, true] {
            let result = if prepared {
                c.exec_drop(sql, ()).await
            } else {
                c.query_drop(sql).await
            };
            match result {
                Err(mysql_async::Error::Server(e)) => {
                    assert_eq!(e.code, 1064, "{sql}: {e}");
                    assert!(e.message.contains("near 'RETURNING"), "{sql}: {e}");
                }
                other => panic!("{sql} (prepared: {prepared}): {other:?}"),
            }
        }
    }
    // Nothing was written, and RETURNING in JSON_VALUE is unaffected.
    let rows: Vec<(u64, String)> = c.query("SELECT id, name FROM zz_r").await.unwrap();
    assert_eq!(rows, [(1, "kept".to_string())]);
    let n: Option<i64> = c
        .query_first("SELECT JSON_VALUE('{\"a\": 5}', '$.a' RETURNING SIGNED)")
        .await
        .unwrap();
    assert_eq!(n, Some(5));
}

#[tokio::test]
async fn aggregates_inside_is_and_their_result_types() {
    // `MAX(id) IS NOT NULL` was refused with 1235: an aggregate was evaluated
    // only inside arithmetic, functions and CASE. And an expression over
    // aggregates had no type of its own: `COALESCE(MAX(n), 0)` went out as
    // VAR_STRING, `MAX(u) + 1` over a BIGINT UNSIGNED as DOUBLE,
    // `COUNT(*) + 1` as DECIMAL -- not what a typed client decodes.
    use mysql_async::consts::ColumnType as T;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE zz_g (g INT, v INT NULL, u BIGINT UNSIGNED, s VARCHAR(10), d DECIMAL(10,2))",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO zz_g VALUES (1, 1, 10, 'ab', 1.50), (1, NULL, 20, 'cd', 2.00), \
         (2, NULL, 30, NULL, NULL), (3, 5, 40, 'x', 3.25), (3, 7, 50, 'y', 4.00)",
    )
    .await
    .unwrap();

    type Group = (i64, i64, i64, i64, Option<i64>, Option<i64>);
    let rows: Vec<Group> = c
        .exec(
            "SELECT g, MAX(v) IS NULL, SUM(v) IS NOT NULL, (MAX(v) > 3) IS TRUE, \
             MAX(v) BETWEEN 2 AND 6, MAX(s) LIKE 'c%' FROM zz_g GROUP BY g ORDER BY g",
            (),
        )
        .await
        .unwrap();
    assert_eq!(
        rows,
        [
            (1, 0, 1, 0, Some(0), Some(1)),
            (2, 1, 0, 0, None, None),
            (3, 0, 1, 1, Some(0), Some(0)),
        ]
    );
    let groups: Vec<i64> = c
        .exec(
            "SELECT g FROM zz_g GROUP BY g HAVING MAX(v) IS NOT NULL ORDER BY g",
            (),
        )
        .await
        .unwrap();
    assert_eq!(groups, [1, 3]);

    // Types and UNSIGNED flags as MySQL 8.4 sends them, over the binary
    // protocol, and the values decode as those types.
    let row: mysql_async::Row = c
        .exec_first(
            "SELECT MAX(u) + 1, COALESCE(MAX(v), 0), COUNT(*) + 1, COALESCE(MAX(u), 0), \
             MAX(u) > 0, COALESCE(MAX(d), 0), MAX(u) - MIN(u), MAX(id_free) IS NULL \
             FROM zz_g, (SELECT NULL AS id_free) AS f",
            (),
        )
        .await
        .unwrap()
        .unwrap();
    let described: Vec<(T, bool)> = row
        .columns_ref()
        .iter()
        .map(|c| {
            (
                c.column_type(),
                c.flags().contains(MySqlColumnFlags::UNSIGNED_FLAG),
            )
        })
        .collect();
    assert_eq!(
        described,
        [
            (T::MYSQL_TYPE_LONGLONG, true),
            (T::MYSQL_TYPE_LONGLONG, false),
            (T::MYSQL_TYPE_LONGLONG, false),
            (T::MYSQL_TYPE_NEWDECIMAL, false),
            (T::MYSQL_TYPE_LONGLONG, false),
            (T::MYSQL_TYPE_NEWDECIMAL, false),
            (T::MYSQL_TYPE_LONGLONG, true),
            (T::MYSQL_TYPE_LONGLONG, false),
        ]
    );
    let values: (u64, i64, i64, String, i64, String, u64, i64) = mysql_async::from_row(row);
    assert_eq!(values, (51, 7, 6, "50".into(), 1, "4.00".into(), 40, 1));
}

#[tokio::test]
async fn comparisons_are_bigints_and_a_bool_column_a_tinyint() {
    // A comparison, `NOT x`, `TRUE` or `x IS NULL` went out as a TINY: MySQL
    // sends every one of them as a LONGLONG. Only a BOOL column itself, and
    // MIN/MAX of one, is a TINY. Types as MySQL 8.4 sends them, over the text
    // and the binary protocol.
    use mysql_async::consts::ColumnType as T;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE zz_b (id INT PRIMARY KEY, b BOOL, n INT, s VARCHAR(10))")
        .await
        .unwrap();
    c.query_drop("INSERT INTO zz_b VALUES (1, 1, 5, 'a')")
        .await
        .unwrap();

    let sql = "SELECT n = 5, NOT b, TRUE, n IS NULL, n BETWEEN 1 AND 9, n IN (1, 5), \
               s LIKE 'a%', n = 5 AND b, EXISTS (SELECT 1 FROM zz_b), COALESCE(b, 0), \
               IF(n = 5, b, 0), b, (n = 5) + 1, NULL = 1 FROM zz_b";
    let expected = [
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_TINY,
        T::MYSQL_TYPE_LONGLONG,
        T::MYSQL_TYPE_LONGLONG,
    ];
    let types = |row: &mysql_async::Row| -> Vec<T> {
        row.columns_ref().iter().map(|c| c.column_type()).collect()
    };
    let text: mysql_async::Row = c.query_first(sql).await.unwrap().unwrap();
    assert_eq!(types(&text), expected);
    let binary: mysql_async::Row = c.exec_first(sql, ()).await.unwrap().unwrap();
    assert_eq!(types(&binary), expected);
    let values: Vec<Option<i64>> = (0..expected.len())
        .map(|i| binary.get::<Option<i64>, _>(i).unwrap())
        .collect();
    assert_eq!(
        values,
        [
            Some(1),
            Some(0),
            Some(1),
            Some(0),
            Some(1),
            Some(1),
            Some(1),
            Some(1),
            Some(1),
            Some(1),
            Some(1),
            Some(1),
            Some(2),
            None
        ]
    );

    // Without FROM, over no rows, and through a derived table and a view.
    for sql in [
        "SELECT 1 = 1, NULL = 1, FALSE",
        "SELECT n = 5, n IS NULL FROM zz_b WHERE id = 0",
        "SELECT x FROM (SELECT n = 5 AS x FROM zz_b) AS d",
    ] {
        let result = c.exec_iter(sql, ()).await.unwrap();
        let columns: Vec<T> = result
            .columns()
            .unwrap()
            .iter()
            .map(|c| c.column_type())
            .collect();
        result.drop_result().await.unwrap();
        assert!(
            !columns.is_empty() && columns.iter().all(|&t| t == T::MYSQL_TYPE_LONGLONG),
            "{sql}: {columns:?}"
        );
    }
    let max: mysql_async::Row = c
        .query_first("SELECT MAX(b), MAX(n = 5) FROM zz_b")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(types(&max), [T::MYSQL_TYPE_TINY, T::MYSQL_TYPE_LONGLONG]);
}

#[tokio::test]
async fn union_columns_take_the_type_every_branch_aggregates_to() {
    // A UNION took its column types from its first branch and kept every
    // other branch's values as they were: 7 under a BOOL came back as 1, and
    // a string under an integer was a value the wire could not encode, so the
    // connection was closed. Types and values as MySQL 8.4 sends them.
    use mysql_async::consts::ColumnType as T;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE zz_u (id INT PRIMARY KEY, b BOOL, n INT, u BIGINT UNSIGNED, \
         d DECIMAL(10,2), f DOUBLE, dt DATE, dtm DATETIME)",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO zz_u VALUES (1, 1, 5, 18446744073709551615, 1.50, 2.5, \
         '2024-01-15', '2024-01-15 10:30:00')",
    )
    .await
    .unwrap();

    let cases: [(&str, T, &[Option<&str>]); 10] = [
        (
            "SELECT b FROM zz_u UNION ALL SELECT 7",
            T::MYSQL_TYPE_LONGLONG,
            &[Some("1"), Some("7")],
        ),
        (
            "SELECT n FROM zz_u UNION ALL SELECT 'x'",
            T::MYSQL_TYPE_VAR_STRING,
            &[Some("5"), Some("x")],
        ),
        (
            "SELECT 1 UNION ALL SELECT 'abc'",
            T::MYSQL_TYPE_VAR_STRING,
            &[Some("1"), Some("abc")],
        ),
        (
            "SELECT n FROM zz_u UNION ALL SELECT u FROM zz_u",
            T::MYSQL_TYPE_NEWDECIMAL,
            &[Some("5"), Some("18446744073709551615")],
        ),
        (
            "SELECT n FROM zz_u UNION ALL SELECT d FROM zz_u",
            T::MYSQL_TYPE_NEWDECIMAL,
            &[Some("5.00"), Some("1.50")],
        ),
        (
            "SELECT d FROM zz_u UNION ALL SELECT f FROM zz_u",
            T::MYSQL_TYPE_DOUBLE,
            &[Some("1.5"), Some("2.5")],
        ),
        (
            "SELECT d FROM zz_u UNION ALL SELECT 'x'",
            T::MYSQL_TYPE_VAR_STRING,
            &[Some("1.50"), Some("x")],
        ),
        (
            "SELECT dt FROM zz_u UNION ALL SELECT dtm FROM zz_u",
            T::MYSQL_TYPE_DATETIME,
            &[Some("2024-01-15 00:00:00"), Some("2024-01-15 10:30:00")],
        ),
        (
            "SELECT dt FROM zz_u UNION ALL SELECT 5",
            T::MYSQL_TYPE_VAR_STRING,
            &[Some("2024-01-15"), Some("5")],
        ),
        (
            "SELECT NULL UNION ALL SELECT 5",
            T::MYSQL_TYPE_LONGLONG,
            &[None, Some("5")],
        ),
    ];
    for (sql, ty, expected) in cases {
        // Text protocol: the type, and the values as text.
        let mut result = c.query_iter(sql).await.unwrap();
        let described = result.columns().unwrap()[0].column_type();
        let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
        let text: Vec<Option<String>> = rows
            .iter()
            .map(|r| match r.as_ref(0).unwrap() {
                mysql_async::Value::NULL => None,
                mysql_async::Value::Bytes(b) => Some(String::from_utf8(b.clone()).unwrap()),
                other => Some(other.as_sql(true)),
            })
            .collect();
        let expected: Vec<Option<String>> =
            expected.iter().map(|v| v.map(str::to_string)).collect();
        assert_eq!((described, &text), (ty, &expected), "{sql}");
        // Binary protocol: the same type, and every row encodes.
        let rows: Vec<mysql_async::Row> = c.exec(sql, ()).await.unwrap();
        assert_eq!(rows[0].columns_ref()[0].column_type(), ty, "{sql}");
        assert_eq!(rows.len(), expected.len(), "{sql}");
    }

    // A dedup compares converted values: `1 UNION '1'` is one row.
    let one: Vec<String> = c.query("SELECT 1 UNION SELECT '1'").await.unwrap();
    assert_eq!(one, ["1"]);
    // INTERSECT and EXCEPT aggregate the same way.
    let except: Vec<String> = c
        .query("SELECT n FROM zz_u EXCEPT SELECT 'x'")
        .await
        .unwrap();
    assert_eq!(except, ["5"]);
    // Branches of different widths are MySQL's 1222.
    let err = c
        .query_drop("SELECT 1, 2 UNION SELECT 3")
        .await
        .unwrap_err();
    assert!(
        matches!(&err, mysql_async::Error::Server(e) if e.code == 1222),
        "{err:?}"
    );
}

#[tokio::test]
async fn tinyint_columns_are_sent_as_tiny() {
    // A TINYINT, and a TINYINT(1) above all -- Laravel's boolean column --
    // went out as a LONGLONG: it is stored as a 64-bit integer, as every
    // integer is. MySQL describes it as a TINY and sends it one byte wide.
    // Types and values as MySQL 8.4 sends them.
    use mysql_async::consts::ColumnType as T;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE zz_ti (id INT PRIMARY KEY, t1 TINYINT(1), t4 TINYINT, \
         tu TINYINT UNSIGNED, n INT)",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO zz_ti VALUES (1, 1, -128, 255, 5), (2, 5, 127, 0, 6)")
        .await
        .unwrap();

    let sql = "SELECT t1, t4, tu, MAX(t1), MIN(t4), t1 + 0, COALESCE(t1, 0) FROM zz_ti \
               WHERE id = 1 GROUP BY t1, t4, tu";
    let expected = [
        (T::MYSQL_TYPE_TINY, false, 1),
        (T::MYSQL_TYPE_TINY, false, 4),
        (T::MYSQL_TYPE_TINY, true, 3),
        (T::MYSQL_TYPE_TINY, false, 1),
        (T::MYSQL_TYPE_TINY, false, 4),
        (T::MYSQL_TYPE_LONGLONG, false, 20),
        (T::MYSQL_TYPE_LONGLONG, false, 20),
    ];
    let described = |row: &mysql_async::Row| -> Vec<(T, bool, u32)> {
        row.columns_ref()
            .iter()
            .map(|c| {
                (
                    c.column_type(),
                    c.flags().contains(MySqlColumnFlags::UNSIGNED_FLAG),
                    c.column_length(),
                )
            })
            .collect()
    };
    let text: mysql_async::Row = c.query_first(sql).await.unwrap().unwrap();
    assert_eq!(described(&text), expected);
    let binary: mysql_async::Row = c.exec_first(sql, ()).await.unwrap().unwrap();
    assert_eq!(described(&binary), expected);
    // One byte wide over the binary protocol, the extremes included.
    let values: (i8, i8, u8, i8, i8, i64, i64) = mysql_async::from_row(binary);
    assert_eq!(values, (1, -128, 255, 1, -128, 1, 1));
    let values: Vec<(i8, i8, u8)> = c
        .exec("SELECT t1, t4, tu FROM zz_ti ORDER BY id", ())
        .await
        .unwrap();
    assert_eq!(values, [(1, -128, 255), (5, 127, 0)]);

    // Through a derived table, a view and a UNION of TINYINTs it stays one;
    // a UNION with an INT is the INT.
    c.query_drop("CREATE VIEW zz_tiv AS SELECT t1 FROM zz_ti")
        .await
        .unwrap();
    for (sql, ty) in [
        (
            "SELECT t1 FROM (SELECT t1 FROM zz_ti) AS d",
            T::MYSQL_TYPE_TINY,
        ),
        ("SELECT t1 FROM zz_tiv", T::MYSQL_TYPE_TINY),
        (
            "SELECT t1 FROM zz_ti UNION ALL SELECT t4 FROM zz_ti",
            T::MYSQL_TYPE_TINY,
        ),
        // A TINYINT and an INT are the INT, as MySQL widens them.
        (
            "SELECT t1 FROM zz_ti UNION ALL SELECT n FROM zz_ti",
            T::MYSQL_TYPE_LONG,
        ),
    ] {
        let rows: Vec<mysql_async::Row> = c.exec(sql, ()).await.unwrap();
        assert_eq!(rows[0].columns_ref()[0].column_type(), ty, "{sql}");
    }
}

#[tokio::test]
async fn smallint_mediumint_and_int_columns_are_sent_as_mysql_sends_them() {
    // A SMALLINT, MEDIUMINT or INT went out as a LONGLONG, eight bytes wide:
    // each is stored as a 64-bit integer. MySQL describes them as SHORT,
    // INT24 and LONG, sends them two, four and four bytes wide, and gives them
    // lengths 6, 9 and 11 (one less unsigned). A BIGINT stays a LONGLONG.
    // Types, lengths and values as MySQL 8.4 sends them.
    use mysql_async::consts::ColumnType as T;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE zz_in (id INT UNSIGNED PRIMARY KEY, s SMALLINT, su SMALLINT UNSIGNED, \
         m MEDIUMINT, i INT, iu INT UNSIGNED, i11 INT(11), b BIGINT)",
    )
    .await
    .unwrap();
    c.query_drop(
        "INSERT INTO zz_in VALUES \
         (1, -32768, 65535, -8388608, -2147483648, 4294967295, 7, 5), \
         (2, 32767, 0, 8388607, 2147483647, 0, 8, 6)",
    )
    .await
    .unwrap();

    let sql = "SELECT id, s, su, m, i, iu, i11, b FROM zz_in ORDER BY id";
    let expected = [
        (T::MYSQL_TYPE_LONG, true, 10),
        (T::MYSQL_TYPE_SHORT, false, 6),
        (T::MYSQL_TYPE_SHORT, true, 5),
        (T::MYSQL_TYPE_INT24, false, 9),
        (T::MYSQL_TYPE_LONG, false, 11),
        (T::MYSQL_TYPE_LONG, true, 10),
        (T::MYSQL_TYPE_LONG, false, 11),
        (T::MYSQL_TYPE_LONGLONG, false, 20),
    ];
    let described = |row: &mysql_async::Row| -> Vec<(T, bool, u32)> {
        row.columns_ref()
            .iter()
            .map(|c| {
                (
                    c.column_type(),
                    c.flags().contains(MySqlColumnFlags::UNSIGNED_FLAG),
                    c.column_length(),
                )
            })
            .collect()
    };
    let text: Vec<mysql_async::Row> = c.query(sql).await.unwrap();
    assert_eq!(described(&text[0]), expected);
    let binary: Vec<mysql_async::Row> = c.exec(sql, ()).await.unwrap();
    assert_eq!(described(&binary[0]), expected);
    // As wide as the type over the binary protocol, the extremes included.
    type Ints = (u32, i16, u16, i32, i32, u32, i32, i64);
    let values: Vec<Ints> = binary.into_iter().map(mysql_async::from_row).collect();
    assert_eq!(
        values,
        [
            (1, -32768, 65535, -8388608, -2147483648, 4294967295, 7, 5),
            (2, 32767, 0, 8388607, 2147483647, 0, 8, 6),
        ]
    );

    // MIN/MAX keep the type, arithmetic is a BIGINT, and a UNION is the wider.
    let row: mysql_async::Row = c
        .exec_first(
            "SELECT MAX(s), MIN(i), MAX(iu), i + 0 FROM zz_in GROUP BY i ORDER BY i",
            (),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.columns_ref()
            .iter()
            .map(|c| c.column_type())
            .collect::<Vec<_>>(),
        [
            T::MYSQL_TYPE_SHORT,
            T::MYSQL_TYPE_LONG,
            T::MYSQL_TYPE_LONG,
            T::MYSQL_TYPE_LONGLONG
        ]
    );
    for (sql, ty) in [
        (
            "SELECT i FROM zz_in UNION ALL SELECT s FROM zz_in",
            T::MYSQL_TYPE_LONG,
        ),
        (
            "SELECT m FROM zz_in UNION ALL SELECT s FROM zz_in",
            T::MYSQL_TYPE_INT24,
        ),
        (
            "SELECT i FROM zz_in UNION ALL SELECT b FROM zz_in",
            T::MYSQL_TYPE_LONGLONG,
        ),
    ] {
        let rows: Vec<mysql_async::Row> = c.exec(sql, ()).await.unwrap();
        assert_eq!(rows[0].columns_ref()[0].column_type(), ty, "{sql}");
    }
}

/// A bare-bones MySQL client over a socket, for what `mysql_async` does not
/// expose: the status flags of an OK packet.
struct RawConn {
    stream: tokio::net::TcpStream,
    /// The server's greeting packet, as it came.
    greeting: Vec<u8>,
}

impl RawConn {
    /// Log in as `root` without a password and select no database.
    async fn connect(port: u16) -> RawConn {
        RawConn::connect_with(port, 0).await
    }

    /// As [`RawConn::connect`], asking for the capabilities `extra` too.
    async fn connect_with(port: u16, extra: u32) -> RawConn {
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let mut conn = RawConn {
            stream,
            greeting: Vec::new(),
        };
        conn.greeting = conn.read_packet().await;
        // CLIENT_PROTOCOL_41 | CLIENT_SECURE_CONNECTION | CLIENT_PLUGIN_AUTH
        let capabilities: u32 = 0x0000_0200 | 0x0000_8000 | 0x0008_0000 | extra;
        let mut response = Vec::new();
        response.extend_from_slice(&capabilities.to_le_bytes());
        response.extend_from_slice(&(16u32 * 1024 * 1024).to_le_bytes());
        response.push(255); // utf8mb4_0900_ai_ci
        response.extend_from_slice(&[0; 23]);
        response.extend_from_slice(b"root\0");
        response.push(0); // no auth response
        response.extend_from_slice(b"mysql_native_password\0");
        conn.write_packet(1, &response).await;
        let ok = conn.read_packet().await;
        assert_eq!(ok[0], 0x00, "login: {ok:?}");
        conn
    }

    async fn read_packet(&mut self) -> Vec<u8> {
        use tokio::io::AsyncReadExt;
        let mut header = [0u8; 4];
        self.stream.read_exact(&mut header).await.unwrap();
        let len = u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize;
        let mut payload = vec![0u8; len];
        self.stream.read_exact(&mut payload).await.unwrap();
        payload
    }

    async fn write_packet(&mut self, seq: u8, payload: &[u8]) {
        use tokio::io::AsyncWriteExt;
        let len = (payload.len() as u32).to_le_bytes();
        self.stream
            .write_all(&[len[0], len[1], len[2], seq])
            .await
            .unwrap();
        self.stream.write_all(payload).await.unwrap();
    }

    /// Send a command and return the status flags of the OK packet it gets.
    async fn command(&mut self, command: u8, argument: &[u8]) -> u16 {
        let mut payload = vec![command];
        payload.extend_from_slice(argument);
        self.write_packet(0, &payload).await;
        let ok = self.read_packet().await;
        assert_eq!(ok[0], 0x00, "an OK packet: {ok:?}");
        // 0x00, affected rows and last insert id as length-encoded integers
        // (one byte each when below 251), then the two-byte status flags.
        let mut at = 1;
        for _ in 0..2 {
            at += match ok[at] {
                0xfc => 3,
                0xfd => 4,
                0xfe => 9,
                _ => 1,
            };
        }
        u16::from_le_bytes([ok[at], ok[at + 1]])
    }

    async fn query(&mut self, sql: &str) -> u16 {
        self.command(0x03, sql.as_bytes()).await
    }

    /// Send a command and return the first packet of its reply as it is.
    async fn reply(&mut self, command: u8, argument: &[u8]) -> Vec<u8> {
        let mut payload = vec![command];
        payload.extend_from_slice(argument);
        self.write_packet(0, &payload).await;
        self.read_packet().await
    }
}

/// The error code and message of an ERR packet.
fn raw_error(packet: &[u8]) -> (u16, String) {
    assert_eq!(packet[0], 0xff, "an ERR packet: {packet:?}");
    let code = u16::from_le_bytes([packet[1], packet[2]]);
    // 0xff, the code, '#' and the five-byte SQL state, then the message.
    (code, String::from_utf8_lossy(&packet[9..]).into_owned())
}

#[tokio::test]
async fn unknown_commands_are_1047_and_statement_commands_answer_as_mysql() {
    // Any command the parser did not know got an OK packet, as though it had
    // been carried out, and a statement command with an unknown id or too
    // short a payload dropped the connection. Replies as MySQL 8.4 sends them,
    // the connection kept throughout.
    const COM_PING: u8 = 0x0e;
    let srv = TestServer::start().await;
    let mut c = RawConn::connect(srv.port).await;
    let unknown = (1047, "Unknown command".to_string());
    let malformed = (1835, "Malformed communication packet.".to_string());

    // COM_SLEEP, COM_CREATE_DB, COM_SHUTDOWN, COM_PROCESS_KILL, COM_TIME,
    // COM_DAEMON and bytes past the last command are unknown to MySQL 8.4.
    for command in [0x00, 0x05, 0x08, 0x0c, 0x0f, 0x1d, 0x22, 0x63, 0xff] {
        assert_eq!(
            raw_error(&c.reply(command, b"").await),
            unknown,
            "command {command:#04x}"
        );
    }
    assert_eq!(c.command(COM_PING, b"").await, 0x02);

    // COM_STATISTICS: one line of status, no header byte.
    let line = String::from_utf8(c.reply(0x09, b"").await).unwrap();
    assert!(line.starts_with("Uptime: "), "{line}");
    assert!(line.contains("  Threads: "), "{line}");
    assert!(line.contains("  Queries per second avg: "), "{line}");
    // COM_DEBUG: an EOF packet for an administrator.
    assert_eq!(c.reply(0x0d, b"").await, [0xfe, 0, 0, 0x02, 0]);

    // A prepared statement, to reset and fetch from.
    let prepared = c.reply(0x16, b"SELECT ?").await;
    assert_eq!(prepared[0], 0x00, "{prepared:?}");
    let stmt = u32::from_le_bytes([prepared[1], prepared[2], prepared[3], prepared[4]]);
    let columns = u16::from_le_bytes([prepared[5], prepared[6]]);
    let params = u16::from_le_bytes([prepared[7], prepared[8]]);
    for count in [params, columns] {
        if count > 0 {
            for _ in 0..=count {
                c.read_packet().await; // the definitions and their EOF
            }
        }
    }
    let id = stmt.to_le_bytes();
    let mut fetch = id.to_vec();
    fetch.extend_from_slice(&1u32.to_le_bytes());

    // COM_STMT_RESET: OK for the statement, 1243 for an unknown one.
    assert_eq!(c.command(0x1a, &id).await, 0x02);
    assert_eq!(
        raw_error(&c.reply(0x1a, &99u32.to_le_bytes()).await),
        (
            1243,
            "Unknown prepared statement handler (99) given to mysql_stmt_precheck".to_string()
        )
    );
    assert_eq!(raw_error(&c.reply(0x1a, &[1, 0]).await), malformed);
    // COM_STMT_FETCH: no statement runs with a cursor.
    assert_eq!(
        raw_error(&c.reply(0x1c, &fetch).await),
        (1421, format!("The statement ({stmt}) has no open cursor."))
    );
    assert_eq!(raw_error(&c.reply(0x1c, &id).await), malformed);

    // COM_STMT_EXECUTE of an unknown id is 1243, a short one 1835.
    let mut execute = 999u32.to_le_bytes().to_vec();
    execute.push(0);
    execute.extend_from_slice(&1u32.to_le_bytes());
    assert_eq!(raw_error(&c.reply(0x17, &execute).await).0, 1243);
    assert_eq!(raw_error(&c.reply(0x17, &[1, 0, 0, 0]).await), malformed);
    // COM_STMT_SEND_LONG_DATA has no reply, for an unknown id either; a
    // short one, or a short COM_STMT_CLOSE, is 1835.
    let mut long_data = 999u32.to_le_bytes().to_vec();
    long_data.extend_from_slice(&[0, 0]);
    long_data.extend_from_slice(b"abc");
    c.write_packet(0, &[&[0x18u8][..], &long_data].concat())
        .await;
    assert_eq!(c.command(COM_PING, b"").await, 0x02);
    assert_eq!(raw_error(&c.reply(0x18, &[1]).await), malformed);
    assert_eq!(raw_error(&c.reply(0x19, &[1]).await), malformed);
    assert_eq!(c.command(COM_PING, b"").await, 0x02);
}

#[tokio::test]
async fn set_option_answers_eof_and_switches_multi_statements() {
    // COM_SET_OPTION got an OK packet where MySQL 8.4 sends an EOF packet --
    // or, for a client with CLIENT_DEPRECATE_EOF, the OK packet headed 0xFE
    // that stands for one -- and the option was ignored. PHP's mysqlnd turns
    // multi-statements on and off this way around multi_query(). Bytes and
    // errors as MySQL 8.4 sends them.
    const COM_SET_OPTION: u8 = 0x1b;
    const ON: &[u8] = &[0, 0];
    const OFF: &[u8] = &[1, 0];
    const CLIENT_MULTI_STATEMENTS: u32 = 0x0001_0000;
    const CLIENT_MULTI_RESULTS: u32 = 0x0002_0000;
    const CLIENT_DEPRECATE_EOF: u32 = 0x0100_0000;
    let srv = TestServer::start().await;

    // Without CLIENT_DEPRECATE_EOF: an EOF packet -- 0xFE, no warnings, the
    // status flags.
    let mut c = RawConn::connect_with(srv.port, CLIENT_MULTI_RESULTS).await;
    assert_eq!(c.reply(COM_SET_OPTION, ON).await, [0xfe, 0, 0, 0x02, 0]);
    assert_eq!(c.reply(COM_SET_OPTION, OFF).await, [0xfe, 0, 0, 0x02, 0]);

    let mut c = RawConn::connect_with(
        srv.port,
        CLIENT_MULTI_STATEMENTS | CLIENT_MULTI_RESULTS | CLIENT_DEPRECATE_EOF,
    )
    .await;
    c.command(0x02, b"elyra").await;
    c.query("CREATE TABLE zz_setopt_t (a INT)").await;
    // With it: the OK packet headed 0xFE, without an info string.
    assert_eq!(
        c.reply(COM_SET_OPTION, OFF).await,
        [0xfe, 0, 0, 0x02, 0, 0, 0]
    );
    // Off: a text of two statements is a syntax error at the second, and
    // neither runs. A trailing `;` or comment is not a second statement.
    let (code, message) = raw_error(
        &c.reply(
            0x03,
            b"INSERT INTO zz_setopt_t VALUES (1);\n  INSERT INTO zz_setopt_t VALUES (2)",
        )
        .await,
    );
    assert_eq!(code, 1064);
    assert!(
        message.ends_with("near 'INSERT INTO zz_setopt_t VALUES (2)' at line 2"),
        "{message}"
    );
    assert_eq!(
        c.query("INSERT INTO zz_setopt_t VALUES (1); -- one").await,
        0x02
    );
    // In a transaction the flags say so.
    c.query("BEGIN").await;
    assert_eq!(
        c.reply(COM_SET_OPTION, ON).await,
        [0xfe, 0, 0, 0x03, 0, 0, 0]
    );
    c.query("ROLLBACK").await;
    // On again: both run, each with its own OK, the first with
    // SERVER_MORE_RESULTS_EXISTS.
    assert_eq!(
        c.query("INSERT INTO zz_setopt_t VALUES (2); INSERT INTO zz_setopt_t VALUES (3)")
            .await,
        0x0a
    );
    let last = c.read_packet().await;
    assert_eq!(last[0], 0x00, "the second statement's OK: {last:?}");
    // An option other than on and off is unknown; a payload under two bytes
    // is malformed.
    assert_eq!(
        raw_error(&c.reply(COM_SET_OPTION, &[2, 0]).await),
        (1047, "Unknown command".to_string())
    );
    assert_eq!(
        raw_error(&c.reply(COM_SET_OPTION, &[0]).await),
        (1835, "Malformed communication packet.".to_string())
    );
    // The rows 1, 2 and 3: the refused text inserted nothing.
    assert_eq!(
        c.reply(0x03, b"SELECT COUNT(*) FROM zz_setopt_t").await,
        [1]
    );
    let _column = c.read_packet().await;
    assert_eq!(c.read_packet().await, [1, b'3']);
    assert_eq!(c.read_packet().await[0], 0xfe);
    c.query("DROP TABLE zz_setopt_t").await;
}

#[tokio::test]
async fn execute_reusing_bound_types_reads_the_values_as_sent() {
    // COM_STMT_EXECUTE's new-params-bound flag was consumed only when it was
    // 1. A client that sends 0 on a later execution, reusing the types it
    // sent before -- libmysqlclient, mysqlnd and Connector/J do -- had the 0
    // read as the first byte of its first value: 1 became 256 and 'abc' an
    // empty string. Rows and errors as MySQL 8.4 sends them.
    let srv = TestServer::start().await;
    let mut c = RawConn::connect(srv.port).await;

    let ok = c.reply(0x16, b"SELECT ?, ?").await;
    assert_eq!(ok[0], 0x00, "prepare: {ok:?}");
    let id = [ok[1], ok[2], ok[3], ok[4]];
    let columns = u16::from_le_bytes([ok[5], ok[6]]);
    let params = u16::from_le_bytes([ok[7], ok[8]]);
    assert_eq!(params, 2);
    for _ in 0..params + 1 {
        c.read_packet().await;
    }
    if columns > 0 {
        for _ in 0..columns + 1 {
            c.read_packet().await;
        }
    }

    // id, no cursor, one iteration, a one-byte null bitmap, then the flag.
    let execute = |flag: u8, n: i64, s: &[u8]| {
        let mut p = id.to_vec();
        p.extend_from_slice(&[0, 1, 0, 0, 0, 0, flag]);
        if flag == 1 {
            p.extend_from_slice(&[0x08, 0, 0xfd, 0]); // LONGLONG, VAR_STRING
        }
        p.extend_from_slice(&n.to_le_bytes());
        p.push(s.len() as u8);
        p.extend_from_slice(s);
        p
    };
    let row = |n: i64, s: &[u8]| {
        let mut r = vec![0x00, 0x00];
        r.extend_from_slice(&n.to_le_bytes());
        r.push(s.len() as u8);
        r.extend_from_slice(s);
        r
    };
    for (flag, n, s) in [(1, 1, &b"abc"[..]), (0, 1, b"abc"), (0, 7, b"xyz")] {
        assert_eq!(
            c.reply(0x17, &execute(flag, n, s)).await,
            [2],
            "flag {flag}"
        );
        for _ in 0..3 {
            c.read_packet().await; // two columns and their EOF
        }
        assert_eq!(c.read_packet().await, row(n, s), "flag {flag}");
        assert_eq!(c.read_packet().await[0], 0xfe);
    }

    // A first execution that reuses types it never sent is 1210; a packet
    // without the flag is malformed.
    let ok = c.reply(0x16, b"SELECT ?").await;
    let fresh = [ok[1], ok[2], ok[3], ok[4]];
    for _ in 0..2 {
        c.read_packet().await;
    }
    let mut p = fresh.to_vec();
    p.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0]);
    p.extend_from_slice(&5i64.to_le_bytes());
    assert_eq!(
        raw_error(&c.reply(0x17, &p).await),
        (
            1210,
            "Incorrect arguments to mysqld_stmt_execute".to_string()
        )
    );
    let mut p = id.to_vec();
    p.extend_from_slice(&[0, 1, 0, 0, 0, 0]);
    assert_eq!(
        raw_error(&c.reply(0x17, &p).await),
        (1835, "Malformed communication packet.".to_string())
    );
}

#[tokio::test]
async fn comments_and_use_do_not_smuggle_statements_or_values() {
    // Three ways around one statement per text, as the 1.13.27 audit found
    // them. A prepared `/*/ ? */` counted a marker the parser did not see,
    // and the value went into the comment as text, where its `*/` ran the
    // rest as SQL. A `;` inside a version comment that runs was not seen
    // as ending a statement, so `SELECT 1 /*! ; DROP TABLE t */` ran both
    // without CLIENT_MULTI_STATEMENTS. And `USE db; ...` was read by the
    // wire layer, which set the database to the whole text and dropped the
    // rest. Results and errors as MySQL 8.4 gives them.
    let srv = TestServer::start().await;
    let mut c = RawConn::connect(srv.port).await;
    c.command(0x02, b"elyra").await;
    c.query("CREATE TABLE zz_smuggle (id INT PRIMARY KEY, pw VARCHAR(20))")
        .await;
    c.query("INSERT INTO zz_smuggle VALUES (1, 'secret')").await;

    // No marker in `/*/ ? */`: MySQL prepares no parameters.
    let ok = c.reply(0x16, b"SELECT 1 /*/ ? */").await;
    assert_eq!(ok[0], 0x00, "{ok:?}");
    assert_eq!(u16::from_le_bytes([ok[7], ok[8]]), 0);
    let columns = u16::from_le_bytes([ok[5], ok[6]]);
    if columns > 0 {
        for _ in 0..columns + 1 {
            c.read_packet().await;
        }
    }
    // A marker in a version comment that runs is one.
    let ok = c.reply(0x16, b"SELECT ? /*! , ? */").await;
    assert_eq!(u16::from_le_bytes([ok[7], ok[8]]), 2);
    let columns = u16::from_le_bytes([ok[5], ok[6]]);
    for _ in 0..3 + if columns > 0 { columns + 1 } else { 0 } {
        c.read_packet().await;
    }

    // A `;` in a version comment ends a statement; without
    // CLIENT_MULTI_STATEMENTS the text is refused and nothing runs.
    let (code, message) = raw_error(
        &c.reply(0x03, b"SELECT 1 /*! ; DROP TABLE zz_smuggle */")
            .await,
    );
    assert_eq!(code, 1064);
    assert!(
        message.ends_with("near 'DROP TABLE zz_smuggle */' at line 1"),
        "{message}"
    );
    let (code, _) = raw_error(&c.reply(0x16, b"SELECT 1 /*! ; SELECT 2 */").await);
    assert_eq!(code, 1064);
    // `USE` is a statement like any other.
    let (code, message) = raw_error(&c.reply(0x03, b"USE elyra; DROP TABLE zz_smuggle").await);
    assert_eq!(code, 1064);
    assert!(
        message.ends_with("near 'DROP TABLE zz_smuggle' at line 1"),
        "{message}"
    );
    assert_eq!(c.query("use elyra;").await & 0x08, 0);
    // SQL-level PREPARE takes one statement too.
    let (code, message) = raw_error(
        &c.reply(
            0x03,
            b"PREPARE s FROM 'CREATE TABLE zz_b (x INT); CREATE TABLE zz_c (x INT)'",
        )
        .await,
    );
    assert_eq!(code, 1064);
    assert!(
        message.ends_with("near 'CREATE TABLE zz_c (x INT)' at line 1"),
        "{message}"
    );

    // The table is there, in the database it was made in.
    assert_eq!(
        c.reply(0x03, b"SELECT DATABASE(), COUNT(*) FROM zz_smuggle")
            .await,
        [2]
    );
    for _ in 0..3 {
        c.read_packet().await;
    }
    assert_eq!(
        c.read_packet().await,
        [5, b'e', b'l', b'y', b'r', b'a', 1, b'1']
    );
    assert_eq!(c.read_packet().await[0], 0xfe);
    c.query("DROP TABLE zz_smuggle").await;
}

#[tokio::test]
async fn several_statements_need_client_multi_statements() {
    // A query of several statements ran for any client that set
    // CLIENT_MULTI_RESULTS -- and for one with neither flag, every statement
    // ran and only the first one's result was sent. MySQL 8.4 runs them only
    // for a client that set CLIENT_MULTI_STATEMENTS or turned them on with
    // COM_SET_OPTION, and refuses the text with 1064 at the second statement
    // otherwise, running none. The server did not offer the flag either, so a
    // client that masks its flags with the server's could not ask for it.
    // Errors as MySQL 8.4 sends them.
    const CLIENT_MULTI_STATEMENTS: u32 = 0x0001_0000;
    const CLIENT_MULTI_RESULTS: u32 = 0x0002_0000;
    const CLIENT_PS_MULTI_RESULTS: u32 = 0x0004_0000;
    let srv = TestServer::start().await;

    // The greeting offers it: the capabilities' upper two bytes follow the
    // version, the connection id, eight bytes of scramble, a filler, the
    // lower two bytes, the character set and the status flags.
    let c = RawConn::connect(srv.port).await;
    let version_end = c.greeting.iter().position(|&b| b == 0).unwrap();
    let lower = version_end + 1 + 4 + 8 + 1;
    let capabilities = u32::from_le_bytes([
        c.greeting[lower],
        c.greeting[lower + 1],
        c.greeting[lower + 2 + 1 + 2],
        c.greeting[lower + 2 + 1 + 2 + 1],
    ]);
    assert_ne!(
        capabilities & CLIENT_MULTI_STATEMENTS,
        0,
        "{capabilities:#x}"
    );

    let mut c = RawConn::connect_with(srv.port, CLIENT_MULTI_STATEMENTS).await;
    c.command(0x02, b"elyra").await;
    c.query("CREATE TABLE zz_multi_t (a INT)").await;

    for extra in [0, CLIENT_MULTI_RESULTS, CLIENT_PS_MULTI_RESULTS] {
        let mut c = RawConn::connect_with(srv.port, extra).await;
        c.command(0x02, b"elyra").await;
        let (code, message) = raw_error(
            &c.reply(
                0x03,
                b"INSERT INTO zz_multi_t VALUES (1);\nINSERT INTO zz_multi_t VALUES (2);\n",
            )
            .await,
        );
        assert_eq!(code, 1064, "{extra:#x}");
        // MySQL reads the text without the `;` and white space at its end.
        assert!(
            message.ends_with("near 'INSERT INTO zz_multi_t VALUES (2)' at line 2"),
            "{extra:#x}: {message}"
        );
        // Without its leading white space either, so the line counts from
        // the first code.
        let (code, message) = raw_error(&c.reply(0x03, b"\n\n  SELECT 1; SELECT 2 ; ; ").await);
        assert_eq!(code, 1064);
        assert!(message.ends_with("near 'SELECT 2' at line 1"), "{message}");
        // A trailing `;` or comment is not a second statement.
        assert_eq!(
            c.query("DELETE FROM zz_multi_t WHERE a = 9; -- c").await & 0x08,
            0
        );
        // Turned on with COM_SET_OPTION, both run.
        c.reply(0x1b, &[0, 0]).await;
        assert_eq!(
            c.query("INSERT INTO zz_multi_t VALUES (1); INSERT INTO zz_multi_t VALUES (2)")
                .await
                & 0x08,
            0x08
        );
        assert_eq!(c.read_packet().await[0], 0x00);
    }

    // CLIENT_MULTI_STATEMENTS alone is enough.
    assert_eq!(
        c.query("INSERT INTO zz_multi_t VALUES (3); INSERT INTO zz_multi_t VALUES (4)")
            .await
            & 0x08,
        0x08
    );
    assert_eq!(c.read_packet().await[0], 0x00);

    // A statement is prepared one at a time, whatever the client asked for.
    let (code, message) = raw_error(&c.reply(0x16, b"SELECT 1;\nSELECT 2;\n").await);
    assert_eq!(code, 1064);
    assert!(message.ends_with("near 'SELECT 2' at line 2"), "{message}");

    // Three connections inserted 1 and 2, this one 3 and 4; the refused
    // texts inserted nothing.
    assert_eq!(c.reply(0x03, b"SELECT COUNT(*) FROM zz_multi_t").await, [1]);
    let _column = c.read_packet().await;
    let _eof = c.read_packet().await;
    assert_eq!(c.read_packet().await, [1, b'8']);
    assert_eq!(c.read_packet().await[0], 0xfe);
    c.query("DROP TABLE zz_multi_t").await;
}

#[tokio::test]
async fn ping_and_other_bare_ok_packets_carry_the_session_status() {
    // The OK packet for COM_PING had no status flags: inside a transaction
    // SERVER_STATUS_IN_TRANS was cleared, so a client that pings to learn
    // whether its transaction survived an error -- Laravel for Rust 0.4 --
    // took it for gone and dropped the connection. No OK packet carried
    // SERVER_STATUS_AUTOCOMMIT either. Flags as MySQL 8.4 sends them.
    const IN_TRANS: u16 = 0x0001;
    const AUTOCOMMIT: u16 = 0x0002;
    const IN_TRANS_READONLY: u16 = 0x2000;
    const COM_INIT_DB: u8 = 0x02;
    const COM_PING: u8 = 0x0e;
    const COM_RESET_CONNECTION: u8 = 0x1f;
    let srv = TestServer::start().await;
    let mut c = RawConn::connect(srv.port).await;

    assert_eq!(c.command(COM_INIT_DB, b"elyra").await, AUTOCOMMIT);
    assert_eq!(c.command(COM_PING, b"").await, AUTOCOMMIT);
    assert_eq!(
        c.query("CREATE TABLE zz_ping_t (id INT PRIMARY KEY)").await,
        AUTOCOMMIT
    );

    assert_eq!(c.query("BEGIN").await, AUTOCOMMIT | IN_TRANS);
    assert_eq!(
        c.query("INSERT INTO zz_ping_t VALUES (1)").await,
        AUTOCOMMIT | IN_TRANS
    );
    assert_eq!(c.command(COM_PING, b"").await, AUTOCOMMIT | IN_TRANS);
    assert_eq!(
        c.command(COM_INIT_DB, b"elyra").await,
        AUTOCOMMIT | IN_TRANS
    );
    c.query("SAVEPOINT sp1").await;
    // A failed statement leaves the transaction open, and a ping says so.
    c.write_packet(0, b"\x03INSERT INTO zz_ping_t VALUES (1)")
        .await;
    let err = c.read_packet().await;
    assert_eq!((err[0], u16::from_le_bytes([err[1], err[2]])), (0xff, 1062));
    assert_eq!(c.command(COM_PING, b"").await, AUTOCOMMIT | IN_TRANS);
    assert_eq!(
        c.query("ROLLBACK TO SAVEPOINT sp1").await,
        AUTOCOMMIT | IN_TRANS
    );

    // A reset ends the transaction: its OK packet has none.
    assert_eq!(c.command(COM_RESET_CONNECTION, b"").await, AUTOCOMMIT);
    assert_eq!(c.command(COM_PING, b"").await, AUTOCOMMIT);

    // With autocommit off, a write opens a transaction a ping reports.
    c.query("SET autocommit = 0").await;
    assert_eq!(c.command(COM_PING, b"").await, 0);
    assert_eq!(c.query("INSERT INTO zz_ping_t VALUES (2)").await, IN_TRANS);
    assert_eq!(c.command(COM_PING, b"").await, IN_TRANS);
    c.query("ROLLBACK").await;
    c.query("SET autocommit = 1").await;

    // A read-only transaction says so too.
    assert_eq!(
        c.query("START TRANSACTION READ ONLY").await,
        AUTOCOMMIT | IN_TRANS | IN_TRANS_READONLY
    );
    assert_eq!(
        c.command(COM_PING, b"").await,
        AUTOCOMMIT | IN_TRANS | IN_TRANS_READONLY
    );
}

#[tokio::test]
async fn json_functions_match_mysql() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    // `pad` is never read: the scan decodes only what the aggregates name, so
    // JSON_OBJECTAGG's value column must be among them.
    c.query_drop(
        "CREATE TABLE jo (id INT PRIMARY KEY, g INT, k VARCHAR(8), pad VARCHAR(20), \
         v INT, d DECIMAL(5,2), j JSON)",
    )
    .await
    .unwrap();
    c.query_drop(
        r#"INSERT INTO jo VALUES
           (1, 1, 'b', 'x', 10, 1.50, '{"tags": ["a", "b"], "n": 1}'),
           (2, 1, 'a', 'x', NULL, 2.00, '{"tags": ["c"], "n": 2}'),
           (3, 2, 'c', 'x', 30, NULL, NULL),
           (4, 2, 'c', 'x', 40, 3.25, '{"tags": [], "n": 4}')"#,
    )
    .await
    .unwrap();

    let grouped: Vec<(i64, String, String)> = c
        .query("SELECT g, JSON_OBJECTAGG(k, v), JSON_ARRAYAGG(d) FROM jo GROUP BY g ORDER BY g")
        .await
        .unwrap();
    assert_eq!(
        grouped,
        vec![
            (1, r#"{"a": null, "b": 10}"#.into(), "[1.50, 2.00]".into()),
            (2, r#"{"c": 40}"#.into(), "[null, 3.25]".into()),
        ]
    );
    // A key seen twice keeps its last value.
    let all: String = c
        .query_first("SELECT JSON_OBJECTAGG(k, v) FROM jo")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(all, r#"{"a": null, "b": 10, "c": 40}"#);
    let none: Option<String> = c
        .query_first("SELECT JSON_ARRAYAGG(v) FROM jo WHERE id > 99")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(none, None);
    let window: Vec<(i64, String)> = c
        .query("SELECT id, JSON_ARRAYAGG(v) OVER (PARTITION BY g) FROM jo ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        window,
        vec![
            (1, "[10, null]".into()),
            (2, "[10, null]".into()),
            (3, "[30, 40]".into()),
            (4, "[30, 40]".into()),
        ]
    );
    let nested: Vec<String> = c
        .query("SELECT JSON_OBJECT('g', g, 'ids', JSON_ARRAYAGG(id)) FROM jo GROUP BY g ORDER BY g")
        .await
        .unwrap();
    assert_eq!(
        nested,
        [r#"{"g": 1, "ids": [1, 2]}"#, r#"{"g": 2, "ids": [3, 4]}"#]
    );

    type PerRow = (i64, Option<String>, Option<i64>, Option<i64>);
    let per_row: Vec<PerRow> = c
        .query(
            r#"SELECT id, JSON_SEARCH(j, 'all', 'c'), JSON_DEPTH(j),
                      JSON_OVERLAPS(j->'$.tags', '["b", "c"]') FROM jo ORDER BY id"#,
        )
        .await
        .unwrap();
    assert_eq!(
        per_row,
        vec![
            (1, None, Some(3), Some(1)),
            (2, Some(r#""$.tags[0]""#.into()), Some(3), Some(1)),
            (3, None, None, None),
            (4, None, Some(2), Some(0)),
        ]
    );
    let edited: (String, String, String) = c
        .query_first(
            r#"SELECT JSON_MERGE_PATCH(j, '{"n": null, "m": true}'),
                      JSON_ARRAY_APPEND(j, '$.tags', 'z'), JSON_ARRAY_INSERT(j, '$.tags[0]', 'y')
               FROM jo WHERE id = 1"#,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        edited,
        (
            r#"{"m": true, "tags": ["a", "b"]}"#.into(),
            r#"{"n": 1, "tags": ["a", "b", "z"]}"#.into(),
            r#"{"n": 1, "tags": ["y", "a", "b"]}"#.into(),
        )
    );
    let cast: (String, String, String, String) = c
        .query_first(
            "SELECT CAST(d AS JSON), CAST(j AS JSON), CAST(CONCAT('[', id, ']') AS JSON), \
             JSON_PRETTY(j) FROM jo WHERE id = 1",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cast,
        (
            "1.50".into(),
            r#"{"n": 1, "tags": ["a", "b"]}"#.into(),
            "[1]".into(),
            "{\n  \"n\": 1,\n  \"tags\": [\n    \"a\",\n    \"b\"\n  ]\n}".into(),
        )
    );
    c.query_drop("UPDATE jo SET j = JSON_ARRAY_APPEND(j, '$.tags', 'new') WHERE id = 2")
        .await
        .unwrap();
    let j: String = c
        .query_first("SELECT j FROM jo WHERE id = 2")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(j, r#"{"n": 2, "tags": ["c", "new"]}"#);

    // MySQL's JSON error codes; a client may branch on them.
    for (sql, code) in [
        ("SELECT JSON_LENGTH(v) FROM jo WHERE id = 1", 3146),
        ("SELECT JSON_EXTRACT(k, '$') FROM jo WHERE id = 1", 3141),
        ("SELECT CAST('abc' AS JSON)", 3141),
        ("SELECT JSON_SET('[1]', 'x', 1)", 3143),
        ("SELECT JSON_SEARCH('[\"a\"]', 'some', 'a')", 3154),
        ("SELECT JSON_ARRAY_INSERT('[1]', '$', 2)", 3165),
    ] {
        let err = c.query_drop(sql).await.unwrap_err();
        assert!(
            matches!(&err, mysql_async::Error::Server(e) if e.code == code),
            "{sql}: {err:?}"
        );
    }
    c.query_drop("INSERT INTO jo VALUES (5, 3, NULL, 'x', 50, 1.00, '1')")
        .await
        .unwrap();
    let err = c
        .query_drop("SELECT JSON_OBJECTAGG(k, v) FROM jo")
        .await
        .unwrap_err();
    assert!(
        matches!(&err, mysql_async::Error::Server(e) if e.code == 3158),
        "{err:?}"
    );
}

/// FACET lists its values by count, most first, as documented -- not in
/// JSON's key order, which a JSON object is otherwise written in.
#[tokio::test]
async fn facet_orders_values_by_count() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE fo (id INT PRIMARY KEY, c VARCHAR(8))")
        .await
        .unwrap();
    c.query_drop(
        "INSERT INTO fo VALUES (1,'web'),(2,'web'),(3,'web'),(4,'db'),(5,'sys'),(6,'sys')",
    )
    .await
    .unwrap();
    let facet: String = c
        .query_first("SELECT FACET(c) FROM fo")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(facet, r#"{"web": 3, "sys": 2, "db": 1}"#);
}

/// The handshake gives the client its connection's id (`mysql_thread_id()`),
/// the one `CONNECTION_ID()` returns. It was 8 for every connection.
#[tokio::test]
async fn the_handshake_carries_the_connection_id() {
    let srv = TestServer::start().await;
    let mut a = srv.conn().await;
    let mut b = srv.conn().await;
    for c in [&mut a, &mut b] {
        let id: u32 = c
            .query_first("SELECT CONNECTION_ID()")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c.id(), id);
    }
    assert_ne!(a.id(), b.id());
}

/// `SHOW PROCESSLIST` among several statements lists the server's
/// connections, as it does alone. It listed only an engine session, id 1.
#[tokio::test]
async fn show_processlist_among_several_statements_lists_the_connections() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    let _other = srv.conn().await;
    let me: u64 = c
        .query_first("SELECT CONNECTION_ID()")
        .await
        .unwrap()
        .unwrap();
    let mut result = c.query_iter("SHOW PROCESSLIST; SELECT 1").await.unwrap();
    let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
    let ids: Vec<String> = rows
        .into_iter()
        .map(|row| row.get::<String, _>(0).unwrap())
        .collect();
    assert!(ids.contains(&me.to_string()), "{ids:?}");
    assert_eq!(ids.len(), 2, "{ids:?}");
    let rest: Vec<i64> = result.collect().await.unwrap();
    assert_eq!(rest, [1]);
}

/// A YEAR united with an integer that no YEAR holds is not sent as a YEAR.
/// It was, and the binary protocol, unable to send 100000 as one, dropped
/// the connection part way through the result.
#[tokio::test]
async fn a_year_united_with_an_integer_is_not_a_year() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE uy (y YEAR)").await.unwrap();
    c.query_drop("INSERT INTO uy VALUES (2024)").await.unwrap();
    let rows: Vec<i64> = c
        .exec("SELECT y FROM uy UNION ALL SELECT 100000", ())
        .await
        .unwrap();
    assert_eq!(rows, [2024, 100000]);
    c.query_drop("SELECT 1").await.unwrap();
}

/// A value outside a TINYINT's range is refused where it would be stored:
/// in `CREATE TABLE ... AS SELECT`, as a DEFAULT (1067), and by an ALTER that
/// narrows the column, which clips it outside strict mode, as in MySQL. Each
/// used to be stored, and the binary protocol then dropped the connection
/// reading it.
#[tokio::test]
async fn a_tinyint_never_holds_what_it_cannot() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    let code = |e: mysql_async::Error| match e {
        mysql_async::Error::Server(e) => e.code,
        other => panic!("{other:?}"),
    };
    let e = c
        .query_drop("CREATE TABLE ct (c TINYINT) AS SELECT 1000 AS c")
        .await
        .unwrap_err();
    assert_eq!(code(e), 1264);
    c.query_drop("CREATE TABLE dt (id INT)").await.unwrap();
    for sql in [
        "ALTER TABLE dt ADD COLUMN c TINYINT DEFAULT 1000",
        "ALTER TABLE dt MODIFY id SMALLINT DEFAULT 70000",
        "ALTER TABLE dt ALTER COLUMN id SET DEFAULT 99999999999",
        "CREATE TABLE d2 (c TINYINT UNSIGNED DEFAULT -1)",
    ] {
        let e = c.query_drop(sql).await.unwrap_err();
        assert_eq!(code(e), 1067, "{sql}");
    }
    c.query_drop("INSERT INTO dt VALUES (1000)").await.unwrap();
    let e = c
        .query_drop("ALTER TABLE dt MODIFY id TINYINT")
        .await
        .unwrap_err();
    assert_eq!(code(e), 1264);
    c.query_drop("SET SESSION sql_mode = ''").await.unwrap();
    c.query_drop("ALTER TABLE dt MODIFY id TINYINT")
        .await
        .unwrap();
    let raised: Option<(String, u16, String)> = c.query_first("SHOW WARNINGS").await.unwrap();
    assert_eq!(raised.map(|(_, code, _)| code), Some(1264));
    c.query_drop("SET SESSION sql_mode = DEFAULT")
        .await
        .unwrap();
    let mode: String = c.query_first("SELECT @@sql_mode").await.unwrap().unwrap();
    assert!(mode.contains("STRICT_TRANS_TABLES"), "{mode}");
    let ids: Vec<i64> = c.exec("SELECT id FROM dt", ()).await.unwrap();
    assert_eq!(ids, [127]);
}

/// An administrator through a role is one everywhere: in the statements the
/// engine handles as text (CREATE PROCEDURE, RENAME TABLE, GRANT, BACKUP), and
/// in what the server itself grants an administrator -- every session in the
/// process list. Each used to read the account's own tier alone.
#[tokio::test]
async fn an_administrator_through_a_role_is_one_everywhere() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE TABLE role_t (id INT PRIMARY KEY)",
        "CREATE USER role_bob IDENTIFIED BY 'bob-passw0rd'",
        "CREATE ROLE role_adm",
        "GRANT ALL PRIVILEGES ON *.* TO role_adm",
        "GRANT role_adm TO role_bob",
    ] {
        root.query_drop(sql).await.unwrap();
    }
    let mut bob = srv.conn_as("role_bob", "bob-passw0rd").await;
    let backup = std::env::temp_dir().join(format!("elyra-role-backup-{}.edb", std::process::id()));
    let _ = std::fs::remove_file(&backup);
    for sql in [
        "CREATE PROCEDURE role_p() BEGIN SELECT 1; END".to_string(),
        "RENAME TABLE role_t TO role_t2".to_string(),
        "GRANT SELECT ON role_t2 TO role_adm".to_string(),
        format!("BACKUP TO '{}'", backup.display()),
    ] {
        bob.query_drop(&sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let _ = std::fs::remove_file(&backup);

    // root's session is in bob's process list.
    let users: Vec<(u64, String)> = bob
        .query("SHOW PROCESSLIST")
        .await
        .unwrap()
        .into_iter()
        .map(|row: mysql_async::Row| {
            (
                row.get::<String, _>(0).unwrap().parse().unwrap(),
                row.get(1).unwrap(),
            )
        })
        .collect();
    assert!(users.iter().any(|(_, u)| u == "root"), "{users:?}");

    // Without the role, none of it.
    root.query_drop("REVOKE role_adm FROM role_bob")
        .await
        .unwrap();
    let denied = bob
        .query_drop("CREATE PROCEDURE role_q() BEGIN SELECT 1; END")
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("ERROR 1044"), "{denied}");
    let users: Vec<mysql_async::Row> = bob.query("SHOW PROCESSLIST").await.unwrap();
    assert_eq!(users.len(), 1);
}

/// A replica (or a cluster follower) serves reads only. A stale materialized
/// view is read as last refreshed there -- the refresh is a write -- and no
/// grant lifts a connection past `Read`: a stored account granted INSERT
/// wrote to the replica. On a writable server, any reader of a stale view gets
/// it refreshed; the refresh used to need the reader to be an administrator.
#[tokio::test]
async fn a_read_only_server_reads_stale_views_and_writes_nothing() {
    let srv = TestServer::start_with_auth("root", "rootpw").await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE TABLE ro_t (id INT PRIMARY KEY)",
        "INSERT INTO ro_t VALUES (1)",
        "CREATE MATERIALIZED VIEW ro_mv AS SELECT COUNT(*) AS n FROM ro_t",
        "INSERT INTO ro_t VALUES (2)",
        "CREATE USER ro_writer IDENTIFIED BY 'writer-passw0rd'",
        "GRANT SELECT, INSERT ON *.* TO ro_writer",
    ] {
        root.query_drop(sql).await.unwrap();
    }
    let mut writer = srv.conn_as("ro_writer", "writer-passw0rd").await;

    srv.read_only
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let n: Option<i64> = root.query_first("SELECT n FROM ro_mv").await.unwrap();
    assert_eq!(n, Some(1), "read as last refreshed");
    let denied = writer
        .query_drop("INSERT INTO ro_t VALUES (3)")
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("access denied"), "{denied}");

    srv.read_only
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let n: Option<i64> = writer.query_first("SELECT n FROM ro_mv").await.unwrap();
    assert_eq!(n, Some(2), "refreshed for a reader who is no administrator");
}

/// A `LIMIT` operand on both protocols, as MySQL 8.4.3 reads it: `LIMIT ?`
/// prepares and takes its value; `LIMIT @v` is 1064 near it at prepare and
/// as a text query.
#[tokio::test]
async fn limit_operands_on_both_protocols() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE lim (id INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO lim VALUES (1), (2), (3)")
        .await
        .unwrap();
    c.query_drop("SET @v = 2").await.unwrap();
    let ids: Vec<i64> = c
        .exec("SELECT id FROM lim ORDER BY id LIMIT ?", (2,))
        .await
        .unwrap();
    assert_eq!(ids, vec![1, 2]);
    let near = "You have an error in your SQL syntax; check the manual that corresponds to \
                your MySQL server version for the right syntax to use near '@v' at line 1";
    let prepared = c
        .prep("SELECT id FROM lim ORDER BY id LIMIT @v")
        .await
        .unwrap_err();
    let text = c
        .query_drop("SELECT id FROM lim ORDER BY id LIMIT @v")
        .await
        .unwrap_err();
    for error in [prepared, text] {
        match error {
            mysql_async::Error::Server(error) => {
                assert_eq!(error.code, 1064, "{}", error.message);
                assert!(error.message.ends_with(near), "{}", error.message);
            }
            other => panic!("{other:?}"),
        }
    }
    // A `LIMIT ?` value on the binary protocol, as MySQL 8.4.3 takes it:
    // NULL is 0, a string its leading integer (`'-1'` wraps to every row),
    // a negative integer 1690 and a float 1210 -- and a DELETE refused
    // deletes nothing.
    let select = "SELECT id FROM lim ORDER BY id LIMIT ?";
    use mysql_async::Value as V;
    for (value, want) in [
        (V::NULL, vec![]),
        (V::Bytes(b"2abc".to_vec()), vec![1, 2]),
        (V::Bytes(b"abc".to_vec()), vec![]),
        (V::Bytes(b"-1".to_vec()), vec![1, 2, 3]),
        (V::UInt(u64::MAX), vec![1, 2, 3]),
    ] {
        let got: Vec<i64> = c.exec(select, vec![value.clone()]).await.unwrap();
        assert_eq!(got, want, "{value:?}");
    }
    for (sql, value, code) in [
        (select, V::Int(-1), 1690),
        (select, V::Double(2.0), 1210),
        ("DELETE FROM lim LIMIT ?", V::Int(-1), 1690),
    ] {
        match c.exec_drop(sql, vec![value.clone()]).await.unwrap_err() {
            mysql_async::Error::Server(error) => {
                assert_eq!(error.code, code, "{value:?}: {}", error.message)
            }
            other => panic!("{other:?}"),
        }
    }
    let left: Option<i64> = c.query_first("SELECT COUNT(*) FROM lim").await.unwrap();
    assert_eq!(left, Some(3));
}

/// A prepared `CALL` with `?` for an OUT or INOUT parameter, over the binary
/// protocol: the parameters come back as a result set of their own before
/// the final OK, as MySQL 8.4.3 sends them (`b` = 30; `x` = 'ab!', `y` =
/// 1.5 after the procedure's own result set). The values used to be pasted
/// in, the OUT value was lost, and with the argument checks it was 1414.
/// `CALL po(?, @o)` writes `@o`.
#[tokio::test]
async fn prepared_call_returns_out_parameters_over_the_binary_protocol() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE PROCEDURE po(IN a INT, OUT b INT) BEGIN SET b = a * 10; END")
        .await
        .unwrap();
    c.query_drop(
        "CREATE PROCEDURE pio(INOUT x VARCHAR(10), OUT y DECIMAL(5,2)) \
         BEGIN SELECT 'rs' AS r; SET x = CONCAT(x, '!'); SET y = 1.5; END",
    )
    .await
    .unwrap();

    async fn result_sets(
        c: &mut mysql_async::Conn,
        sql: &str,
        params: Vec<mysql_async::Value>,
    ) -> Vec<(Vec<String>, Vec<Vec<mysql_async::Value>>)> {
        let mut out = Vec::new();
        let mut result = c.exec_iter(sql, params).await.unwrap();
        loop {
            let columns = result
                .columns_ref()
                .iter()
                .map(|c| c.name_str().into_owned())
                .collect::<Vec<_>>();
            let rows: Vec<mysql_async::Row> = result.collect().await.unwrap();
            if !columns.is_empty() {
                out.push((columns, rows.into_iter().map(|r| r.unwrap()).collect()));
            }
            if result.is_empty() {
                break;
            }
        }
        out
    }

    let sets = result_sets(
        &mut c,
        "CALL po(?, ?)",
        vec![mysql_async::Value::Int(3), mysql_async::Value::NULL],
    )
    .await;
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0].0, ["b"]);
    assert_eq!(sets[0].1, [vec![mysql_async::Value::Int(30)]]);

    let sets = result_sets(
        &mut c,
        "CALL pio(?, ?)",
        vec![
            mysql_async::Value::Bytes(b"ab".to_vec()),
            mysql_async::Value::NULL,
        ],
    )
    .await;
    assert_eq!(sets.len(), 2, "{sets:?}");
    assert_eq!(sets[0].0, ["r"]);
    assert_eq!(sets[1].0, ["x", "y"]);
    assert_eq!(sets[1].1[0][0], mysql_async::Value::Bytes(b"ab!".to_vec()));

    let sets = result_sets(&mut c, "CALL po(?, @o)", vec![mysql_async::Value::Int(4)]).await;
    assert!(sets.is_empty(), "{sets:?}");
    let o: Option<i64> = c.query_first("SELECT @o").await.unwrap();
    assert_eq!(o, Some(40));
    // The variables that carried the parameters are gone.
    let hidden: Option<Option<i64>> = c.query_first("SELECT @__elyra_ps_out_1").await.unwrap();
    assert_eq!(hidden, Some(None));
}

/// A prepared `CALL` with OUT parameters, for a client that did not set
/// `CLIENT_PS_MULTI_RESULTS` (Connector/Python's pure driver sets only
/// `CLIENT_MULTI_RESULTS`): the procedure's rows and the final OK, no OUT
/// parameters, and the connection goes on. The OUT parameters' result set
/// used to be sent to any client, and broke such a one. Without
/// `CLIENT_MULTI_RESULTS` the rows are 1312; with both flags the OUT
/// parameters follow, flagged `SERVER_PS_OUT_PARAMS` in the EOF after their
/// column definitions. Packets as MySQL 8.4.3 sends them.
#[tokio::test]
async fn prepared_call_out_parameters_need_client_ps_multi_results() {
    const CLIENT_MULTI_RESULTS: u32 = 0x0002_0000;
    const CLIENT_PS_MULTI_RESULTS: u32 = 0x0004_0000;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE PROCEDURE pio(INOUT x VARCHAR(10), OUT y DECIMAL(5,2)) \
         BEGIN SELECT 'rs' AS r; SET x = CONCAT(x, '!'); SET y = 1.5; END",
    )
    .await
    .unwrap();
    drop(c);

    let status = |eof: &[u8]| {
        assert_eq!(eof[0], 0xfe, "an EOF packet: {eof:?}");
        u16::from_le_bytes([eof[3], eof[4]])
    };
    let ok_status = |ok: &[u8]| {
        assert_eq!(ok[0], 0x00, "an OK packet: {ok:?}");
        u16::from_le_bytes([ok[3], ok[4]])
    };
    for flags in [
        CLIENT_MULTI_RESULTS,
        CLIENT_PS_MULTI_RESULTS,
        CLIENT_MULTI_RESULTS | CLIENT_PS_MULTI_RESULTS,
    ] {
        let mut c = RawConn::connect_with(srv.port, flags).await;
        c.command(0x02, b"elyra").await;
        let ok = c.reply(0x16, b"CALL pio(?, ?)").await;
        assert_eq!(ok[0], 0x00, "prepare: {ok:?}");
        let id = [ok[1], ok[2], ok[3], ok[4]];
        assert_eq!(u16::from_le_bytes([ok[7], ok[8]]), 2);
        for _ in 0..3 {
            c.read_packet().await; // two parameters and their EOF
        }
        // 'ab' and NULL: a null bitmap with the second bit, new types bound.
        let mut execute = id.to_vec();
        execute.extend_from_slice(&[0, 1, 0, 0, 0, 0b10, 1, 0xfd, 0, 0x06, 0, 2, b'a', b'b']);
        let first = c.reply(0x17, &execute).await;
        if flags == CLIENT_PS_MULTI_RESULTS {
            assert_eq!(
                raw_error(&first),
                (
                    1312,
                    "PROCEDURE elyra.pio can't return a result set in the given context"
                        .to_string()
                )
            );
        } else {
            assert_eq!(first, [1], "{flags:#x}");
            c.read_packet().await; // the column
            c.read_packet().await; // EOF
            assert_eq!(c.read_packet().await, [0, 0, 2, b'r', b's']);
            assert_ne!(status(&c.read_packet().await) & 0x0008, 0);
            if flags & CLIENT_PS_MULTI_RESULTS != 0 {
                assert_eq!(c.read_packet().await, [2], "{flags:#x}");
                c.read_packet().await; // x
                c.read_packet().await; // y
                                       // SERVER_PS_OUT_PARAMS | SERVER_MORE_RESULTS_EXISTS
                assert_eq!(status(&c.read_packet().await) & 0x1008, 0x1008);
                let row = c.read_packet().await;
                assert_eq!(&row[..6], [0, 0, 3, b'a', b'b', b'!']);
                assert_eq!(status(&c.read_packet().await) & 0x0008, 0x0008);
            }
            assert_eq!(ok_status(&c.read_packet().await) & 0x0008, 0, "{flags:#x}");
        }
        // The connection goes on.
        assert_eq!(c.reply(0x03, b"SELECT 42").await, [1], "{flags:#x}");
        c.read_packet().await;
        c.read_packet().await;
        assert_eq!(c.read_packet().await, [2, b'4', b'2']);
        assert_eq!(c.read_packet().await[0], 0xfe);
    }
}

/// `COM_STMT_PREPARE` names what is wrong with a statement's tables, columns
/// and functions, as MySQL 8.4.3 does, with its codes and SQLSTATEs; it used
/// to say that the statement was right. What MySQL prepares still is, and a
/// column that holds a parameter is named by its `?`.
#[tokio::test]
async fn com_stmt_prepare_checks_names() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE pt (id INT PRIMARY KEY, a INT)",
        "INSERT INTO pt VALUES (1, 2)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, code, state, message) in [
        (
            "SELECT * FROM nope WHERE id = ?",
            1146,
            "42S02",
            "Table 'elyra.nope' doesn't exist",
        ),
        (
            "INSERT INTO nope VALUES (?)",
            1146,
            "42S02",
            "Table 'elyra.nope' doesn't exist",
        ),
        (
            "SELECT nope FROM pt",
            1054,
            "42S22",
            "Unknown column 'nope' in 'field list'",
        ),
        (
            "UPDATE pt SET a = ? WHERE nope = ?",
            1054,
            "42S22",
            "Unknown column 'nope' in 'where clause'",
        ),
        (
            "INSERT INTO pt VALUES (?)",
            1136,
            "21S01",
            "Column count doesn't match value count at row 1",
        ),
        (
            "SELECT nofunc(?)",
            1305,
            "42000",
            "FUNCTION elyra.nofunc does not exist",
        ),
        (
            "DELETE zz FROM pt JOIN pt b",
            1109,
            "42S02",
            "Unknown table 'zz' in MULTI DELETE",
        ),
        ("SELECT zz.* FROM pt", 1051, "42S02", "Unknown table 'zz'"),
    ] {
        match c.prep(sql).await {
            Err(mysql_async::Error::Server(error)) => assert_eq!(
                (error.code, &*error.state, &*error.message),
                (code, state, message),
                "{sql}"
            ),
            other => panic!("{sql}: {other:?}"),
        }
    }
    for sql in [
        "DROP TABLE nope",
        "ALTER TABLE nope ADD x INT",
        "SHOW COLUMNS FROM nope",
    ] {
        c.prep(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    // A table made after a refused prepare is found, a temporary one too.
    c.query_drop("CREATE TEMPORARY TABLE nope (id INT)")
        .await
        .unwrap();
    c.exec_drop("INSERT INTO nope VALUES (?)", (7,))
        .await
        .unwrap();
    let rows: Vec<i64> = c
        .exec("SELECT * FROM nope WHERE id = ?", (7,))
        .await
        .unwrap();
    assert_eq!(rows, [7]);

    for (sql, names) in [
        ("SELECT ?", vec!["?"]),
        ("SELECT id, ? FROM pt", vec!["id", "?"]),
        ("SELECT id, ? AS k FROM pt", vec!["id", "k"]),
        ("SELECT * FROM (SELECT ?) d", vec!["?"]),
    ] {
        let mut result = c.exec_iter(sql, (5,)).await.unwrap();
        let got: Vec<String> = result
            .columns()
            .unwrap()
            .iter()
            .map(|column| column.name_str().to_string())
            .collect();
        assert_eq!(got, names, "{sql}");
        let row: mysql_async::Row = result.next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64, _>(names.len() - 1), Some(5), "{sql}");
        result.drop_result().await.unwrap();
    }
}

/// `COM_STMT_PREPARE` refuses a table the account may not use (1142), before
/// it names a column of it.
#[tokio::test]
async fn com_stmt_prepare_checks_privileges_first() {
    let srv =
        TestServer::start_with_tiers(&[("root", "rootpw", elyra_core::Privilege::Admin)]).await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE TABLE pt (id INT PRIMARY KEY, a INT)",
        "CREATE TABLE ps (id INT PRIMARY KEY, z INT)",
        "CREATE USER p IDENTIFIED BY 'Passw0rd1'",
        "GRANT SELECT ON pt TO p",
    ] {
        root.query_drop(sql).await.unwrap();
    }
    let mut c = srv.conn_as("p", "Passw0rd1").await;
    for (sql, command, table) in [
        ("SELECT * FROM ps WHERE id = ?", "SELECT", "ps"),
        ("SELECT nope FROM ps", "SELECT", "ps"),
        (
            "SELECT pt.id FROM pt JOIN ps ON ps.nope = 1",
            "SELECT",
            "ps",
        ),
        ("INSERT INTO pt VALUES (?, ?)", "INSERT", "pt"),
        ("DELETE FROM pt WHERE nope = ?", "DELETE", "pt"),
    ] {
        match c.prep(sql).await {
            Err(mysql_async::Error::Server(error)) => assert_eq!(
                (error.code, error.message),
                (
                    1142,
                    format!("{command} command denied to user 'p'@'localhost' for table '{table}'")
                ),
                "{sql}"
            ),
            other => panic!("{sql}: {other:?}"),
        }
    }
    c.prep("SELECT * FROM pt WHERE id = ?").await.unwrap();
}

/// `ONLY_FULL_GROUP_BY` on the binary protocol, as MySQL 8.4.3 answers it:
/// `COM_STMT_PREPARE` itself returns the 1055 / 1140 / 3065 (a `?` is no
/// constant: `WHERE b = ?` determines no `b`). A statement prepared without
/// the mode runs after it is set, until a table it reads is changed: then it
/// is prepared again, under the sql_mode of that execution.
#[tokio::test]
async fn only_full_group_by_at_prepare() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE fg (a INT, b INT, c INT PRIMARY KEY)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO fg VALUES (1,2,1),(1,3,2),(2,4,3)")
        .await
        .unwrap();
    let not_grouped = |n: usize, column: &str| {
        format!(
            "Expression #{n} of SELECT list is not in GROUP BY clause and contains \
             nonaggregated column 'elyra.fg.{column}' which is not functionally dependent on \
             columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by"
        )
    };
    for (sql, code, message) in [
        ("SELECT a, b FROM fg GROUP BY a", 1055, not_grouped(2, "b")),
        (
            "SELECT SUM(a), b FROM fg",
            1140,
            "In aggregated query without GROUP BY, expression #2 of SELECT list contains \
             nonaggregated column 'elyra.fg.b'; this is incompatible with \
             sql_mode=only_full_group_by"
                .to_string(),
        ),
        (
            "SELECT DISTINCT a FROM fg ORDER BY b",
            3065,
            "Expression #1 of ORDER BY clause is not in SELECT list, references column \
             'elyra.fg.b' which is not in SELECT list; this is incompatible with DISTINCT"
                .to_string(),
        ),
        ("SELECT a, b FROM fg GROUP BY ?", 1055, not_grouped(1, "a")),
        (
            "SELECT a, b FROM fg WHERE b = ? GROUP BY a",
            1055,
            not_grouped(2, "b"),
        ),
    ] {
        match c.prep(sql).await {
            Err(mysql_async::Error::Server(error)) => {
                assert_eq!((error.code, error.message), (code, message), "{sql}");
            }
            other => panic!("{sql}: {other:?}"),
        }
    }
    let rows: Vec<(i64, i64)> = c
        .exec("SELECT a, ? FROM fg GROUP BY a ORDER BY a", (7,))
        .await
        .unwrap();
    assert_eq!(rows, vec![(1, 7), (2, 7)]);

    c.query_drop("SET sql_mode = ''").await.unwrap();
    let loose = c.prep("SELECT a, b FROM fg GROUP BY a").await.unwrap();
    c.query_drop("SET sql_mode = DEFAULT").await.unwrap();
    for _ in 0..2 {
        let rows: Vec<(i64, i64)> = c.exec(&loose, ()).await.unwrap();
        assert_eq!(rows, vec![(1, 2), (2, 4)]);
    }
    c.query_drop("ALTER TABLE fg ADD COLUMN z INT")
        .await
        .unwrap();
    match c.exec_drop(&loose, ()).await {
        Err(mysql_async::Error::Server(error)) => {
            assert_eq!((error.code, error.message), (1055, not_grouped(2, "b")));
        }
        other => panic!("{other:?}"),
    }
    c.query_drop("SET sql_mode = ''").await.unwrap();
    let rows: Vec<(i64, i64)> = c.exec(&loose, ()).await.unwrap();
    assert_eq!(rows, vec![(1, 2), (2, 4)]);
}

/// A binary-protocol statement that does not group, over a name that is
/// later a view that groups (two tables replaced, one of them before the
/// statement first ran), is refused at execution (1055), as MySQL refuses the
/// statement it prepares again.
#[tokio::test]
async fn only_full_group_by_after_a_name_becomes_a_view() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE fv (a INT, b INT)",
        "INSERT INTO fv VALUES (1,2),(1,3),(2,4)",
        "CREATE TABLE w (a INT, b INT)",
        "CREATE TABLE v1 (a INT, b INT)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let over_table = c.prep("SELECT * FROM w").await.unwrap();
    let over_dropped = c.prep("SELECT * FROM v1").await.unwrap();
    c.query_drop("DROP TABLE v1").await.unwrap();
    let rows: Vec<(i64, i64)> = c.exec(&over_table, ()).await.unwrap();
    assert!(rows.is_empty());
    for sql in [
        "DROP TABLE w",
        "SET sql_mode = ''",
        "CREATE VIEW w AS SELECT a, b FROM fv GROUP BY a",
        "CREATE VIEW v1 AS SELECT a, b FROM fv GROUP BY a",
        "SET sql_mode = DEFAULT",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for stmt in [&over_table, &over_dropped] {
        match c.exec_drop(stmt, ()).await {
            Err(mysql_async::Error::Server(error)) => {
                assert_eq!(error.code, 1055, "{}", error.message);
                assert!(error.message.contains("'elyra.fv.b'"), "{}", error.message);
            }
            other => panic!("{other:?}"),
        }
    }
}

/// Rows compared, and grouped by a subquery, on the binary protocol: the
/// 1241, 1055 and 1136 MySQL 8.4.3 gives at `COM_STMT_PREPARE`, and the rows
/// of the statements it accepts.
#[tokio::test]
async fn row_comparisons_and_grouped_subqueries_prepared() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE rt (id INT PRIMARY KEY, a INT, b INT)",
        "INSERT INTO rt VALUES (1,1,1),(2,1,NULL),(3,NULL,1),(4,2,3)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    for (sql, code) in [
        ("SELECT id FROM rt WHERE (a, b) = (?, ?, ?)", 1241),
        ("SELECT id FROM rt WHERE (a, b) < (SELECT ?)", 1241),
        (
            "SELECT (SELECT MAX(x.b) FROM rt x WHERE x.a = rt.a) m, id FROM rt GROUP BY m",
            1055,
        ),
        ("INSERT INTO rt SELECT ?, 2", 1136),
        ("INSERT INTO rt (id, a) VALUES (?, ?), (?)", 1136),
    ] {
        match c.prep(sql).await {
            Err(mysql_async::Error::Server(error)) => assert_eq!(error.code, code, "{sql}"),
            other => panic!("{sql}: {other:?}"),
        }
    }
    let ids: Vec<i64> = c
        .exec("SELECT id FROM rt WHERE (a, b) = (?, ?)", (1, 1))
        .await
        .unwrap();
    assert_eq!(ids, [1]);
    let ids: Vec<i64> = c
        .exec(
            "SELECT id FROM rt WHERE (a, b) > (?, ?) ORDER BY id",
            (1, 0),
        )
        .await
        .unwrap();
    assert_eq!(ids, [1, 4]);
    let compared: Vec<(i64, Option<i64>)> = c
        .exec("SELECT id, (a, b) >= (?, 1) FROM rt ORDER BY id", (1,))
        .await
        .unwrap();
    assert_eq!(compared, [(1, Some(1)), (2, None), (3, None), (4, Some(1))]);
    let groups: Vec<(Option<i64>, i64)> = c
        .exec(
            "SELECT (SELECT MAX(x.b) FROM rt x WHERE x.a = rt.a) m, COUNT(*) FROM rt \
             WHERE id > ? GROUP BY m ORDER BY m",
            (0,),
        )
        .await
        .unwrap();
    assert_eq!(groups, [(None, 1), (Some(1), 2), (Some(3), 1)]);
}

/// Each result set of `result` as its first column's values, then the error
/// that ended it.
async fn sets_then_error<P: mysql_async::prelude::Protocol>(
    mut result: mysql_async::QueryResult<'_, '_, P>,
) -> (Vec<Vec<String>>, Option<mysql_async::ServerError>) {
    let mut sets = Vec::new();
    loop {
        let mut rows = Vec::new();
        loop {
            match result.next().await {
                Ok(Some(row)) => rows.push(row.get::<String, _>(0).unwrap()),
                Ok(None) => break,
                Err(mysql_async::Error::Server(e)) => {
                    sets.extend((!rows.is_empty()).then_some(rows));
                    return (sets, Some(e));
                }
                Err(e) => panic!("{e}"),
            }
        }
        sets.push(rows);
        if result.is_empty() {
            // The driver keeps the error that ended the results for the
            // connection's next use.
            return match result.drop_result().await {
                Err(mysql_async::Error::Server(e)) => (sets, Some(e)),
                other => {
                    other.unwrap();
                    (sets, None)
                }
            };
        }
    }
}

/// A `CALL` that fails has sent the result sets of the statements before,
/// and then sends the error, as MySQL does: it sent the error alone. Text and
/// binary protocols, a nested `CALL`, and one among several statements.
#[tokio::test]
async fn a_failing_call_returns_its_result_sets_and_then_the_error() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE PROCEDURE pf() BEGIN SELECT 'one'; SELECT 'two'; \
         SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'three', MYSQL_ERRNO = 5000; SELECT 'four'; END",
        "CREATE PROCEDURE pn() BEGIN SELECT 'outer'; CALL pf(); SELECT 'never'; END",
        "CREATE PROCEDURE p0() SIGNAL SQLSTATE 'AB123' SET MESSAGE_TEXT = 'alone'",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let sets = |names: &[&str]| -> Vec<Vec<String>> {
        names.iter().map(|n| vec![n.to_string()]).collect()
    };
    for (call, want) in [
        ("CALL pf()", sets(&["one", "two"])),
        ("CALL pn()", sets(&["outer", "one", "two"])),
    ] {
        for binary in [false, true] {
            let (got, error) = if binary {
                sets_then_error(c.exec_iter(call, ()).await.unwrap()).await
            } else {
                sets_then_error(c.query_iter(call).await.unwrap()).await
            };
            assert_eq!(got, want, "{call}, binary: {binary}");
            let error = error.expect("an error");
            assert_eq!((error.code, error.state.as_str()), (5000, "45000"));
            assert_eq!(error.message, "three");
        }
    }
    let result = c
        .query_iter("SELECT 'zero'; CALL pf(); SELECT 'five'")
        .await;
    let (got, error) = sets_then_error(result.unwrap()).await;
    assert_eq!(got, sets(&["zero", "one", "two"]));
    assert_eq!(error.expect("an error").code, 5000);
    // Nothing of them is left for the next statement's error.
    for binary in [false, true] {
        let error = if binary {
            c.exec_drop("CALL p0()", ()).await
        } else {
            c.query_drop("CALL p0()").await
        };
        match error {
            Err(mysql_async::Error::Server(e)) => {
                assert_eq!((e.code, e.state.as_str()), (1644, "AB123"));
                assert_eq!(e.message, "alone");
            }
            other => panic!("{other:?}"),
        }
    }
    let one: Option<i64> = c.query_first("SELECT 1").await.unwrap();
    assert_eq!(one, Some(1));
}

/// `SIGNAL`, `RESIGNAL` and `GET DIAGNOSTICS` cannot be prepared (1295), and
/// a prepared write whose BEFORE trigger signals is refused whole.
#[tokio::test]
async fn signals_over_the_binary_protocol() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "SIGNAL SQLSTATE '45000'",
        "RESIGNAL",
        "GET DIAGNOSTICS @n = NUMBER",
    ] {
        match c.prep(sql).await {
            Err(mysql_async::Error::Server(e)) => {
                assert_eq!((e.code, e.state.as_str()), (1295, "HY000"), "{sql}")
            }
            other => panic!("{sql}: {:?}", other.map(|_| ())),
        }
    }
    for sql in [
        "CREATE TABLE sg (id INT PRIMARY KEY, v INT)",
        "CREATE TRIGGER sg_bi BEFORE INSERT ON sg FOR EACH ROW BEGIN \
         IF NEW.v < 0 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'negative'; END IF; \
         SET NEW.v = NEW.v + 1; END",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let insert = c
        .prep("INSERT INTO sg VALUES (?, ?), (?, ?)")
        .await
        .unwrap();
    c.exec_drop(&insert, (1, 1, 2, 2)).await.unwrap();
    match c.exec_drop(&insert, (3, 3, 4, -4)).await {
        Err(mysql_async::Error::Server(e)) => {
            assert_eq!((e.code, e.state.as_str()), (1644, "45000"));
            assert_eq!(e.message, "negative");
        }
        other => panic!("{other:?}"),
    }
    let rows: Vec<(i64, i64)> = c.query("SELECT * FROM sg ORDER BY id").await.unwrap();
    assert_eq!(rows, [(1, 2), (2, 3)]);
}

/// The engine names an error's SQLSTATE in the diagnostics area, the wire in
/// the packet: from a table each, which agree on every code of both.
#[test]
fn the_engines_and_the_wires_sqlstates_agree() {
    let mut compared = 0;
    for code in 1000..=4200u16 {
        // The wire's table has the codes of an older MySQL.
        let kind = elyra_wire::ErrorKind::from(code);
        if kind as u16 == code {
            let state = elyra_core::sqlstate_of(code);
            assert_eq!(state, kind.sqlstate(), "{code}");
            compared += 1;
        }
    }
    assert!(compared > 800, "{compared}");
}

/// `COALESCE`, `IFNULL`, `IF`, `CASE`, `GREATEST` and `LEAST` give one type
/// whichever argument they return, and every value as that type. The column
/// was typed by its first value and the rest left as they were, so
/// `COALESCE(d, dt)` over a DATE and a DATETIME, or `IFNULL(n, 'none')`,
/// ended the connection at the first row of the other type.
///
/// The statements, types and rows are MySQL 8.4.3's, over both protocols.
#[tokio::test]
async fn mixed_argument_types_match_mysql() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    let mut wrong = Vec::new();
    for line in include_str!("data/common_types.tsv").lines() {
        if line.starts_with('#') {
            continue;
        }
        if let Some(setup) = line.strip_prefix('!') {
            c.query_drop(setup).await.unwrap();
            continue;
        }
        let mut fields = line.split('\t');
        let (sql, types, want) = (
            fields.next().unwrap(),
            fields.next().unwrap(),
            fields.next().unwrap(),
        );
        let mut result = c.query_iter(sql).await.unwrap();
        let got_types = result
            .columns_ref()
            .iter()
            .map(|c| (c.column_type() as u8).to_string())
            .collect::<Vec<_>>()
            .join(",");
        let rows: Vec<mysql_async::Row> = result
            .collect()
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        let count = rows.len();
        let got = rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .map(|v| match v {
                        mysql_async::Value::NULL => "NULL".to_string(),
                        mysql_async::Value::Bytes(b) => String::from_utf8(b).unwrap(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect::<Vec<_>>()
            .join(";");
        if got != want || got_types != types {
            wrong.push(format!(
                "{sql}\n  want {types} {want}\n  got  {got_types} {got}"
            ));
        }
        // The binary protocol sends a value only as wide as its column's type.
        let prepared: Vec<mysql_async::Row> = c
            .exec(sql, ())
            .await
            .unwrap_or_else(|e| panic!("prepared {sql}: {e}"));
        assert_eq!(prepared.len(), count, "prepared {sql}");
    }
    assert!(
        wrong.is_empty(),
        "{} differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// `NOW(6)` and the like, a column default included, read the statement's
/// instant in the session's time zone. With a precision they were read anew
/// for every row, and in UTC whatever `time_zone` said.
#[tokio::test]
async fn the_clock_with_a_precision_is_the_statements() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "SET time_zone = '+05:00'",
        "CREATE TABLE ck (id INT PRIMARY KEY, a DATETIME(6) DEFAULT CURRENT_TIMESTAMP(6), \
         b DATETIME DEFAULT CURRENT_TIMESTAMP, \
         c DATETIME(3) DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3), d DATETIME(6))",
        "INSERT INTO ck (id) VALUES (1), (2), (3)",
        "UPDATE ck SET d = NOW(6)",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let distinct: (u64, u64, u64) = c
        .query_first("SELECT COUNT(DISTINCT a), COUNT(DISTINCT c), COUNT(DISTINCT d) FROM ck")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(distinct, (1, 1, 1));
    let hours = "ROUND(TIMESTAMPDIFF(SECOND, UTC_TIMESTAMP(), {}) / 3600)";
    for e in [
        "a",
        "b",
        "c",
        "d",
        "NOW(6)",
        "LOCALTIME(3)",
        "SYSDATE()",
        "SYSDATE(3)",
    ] {
        let sql = format!("SELECT {} FROM ck WHERE id = 1", hours.replace("{}", e));
        let got: Option<String> = c.query_first(&sql).await.unwrap();
        assert_eq!(got.as_deref(), Some("5"), "{e}");
        let got: Option<String> = c.exec_first(&sql, ()).await.unwrap();
        assert_eq!(got.as_deref(), Some("5"), "prepared {e}");
    }
    for (sql, name) in [
        ("SELECT NOW(7)", "now"),
        ("SELECT CURTIME(9)", "curtime"),
        ("SELECT SYSDATE(7)", "sysdate"),
    ] {
        let err = c.query_drop(sql).await.unwrap_err().to_string();
        assert!(
            err.contains("1426") && err.contains(&format!("'{name}'")),
            "{err}"
        );
    }
}

/// A stored function in a prepared statement: its result has the declared
/// type in the binary protocol, over no rows too, and many connections call
/// functions that write at once.
#[tokio::test(flavor = "multi_thread")]
async fn stored_functions_over_the_binary_protocol() {
    use mysql_async::consts::ColumnType::*;
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    for sql in [
        "CREATE TABLE fw (id INT AUTO_INCREMENT PRIMARY KEY, m INT)",
        "CREATE FUNCTION fi(a INT) RETURNS INT DETERMINISTIC RETURN a * 2",
        "CREATE FUNCTION fd(a INT) RETURNS DATETIME DETERMINISTIC \
         RETURN DATE_ADD('2024-01-01', INTERVAL a DAY)",
        "CREATE FUNCTION fs(a VARCHAR(20)) RETURNS VARCHAR(20) DETERMINISTIC RETURN UPPER(a)",
        "CREATE FUNCTION fw1(a INT) RETURNS INT BEGIN INSERT INTO fw (m) VALUES (a); \
         RETURN LAST_INSERT_ID(); END",
    ] {
        c.query_drop(sql).await.unwrap();
    }
    let query = "SELECT fi(?), CAST(fd(?) AS CHAR), fs(?), fi(1) + 1";
    let row: (i32, String, String, i64) =
        c.exec_first(query, (4, 5, "abc")).await.unwrap().unwrap();
    assert_eq!(row, (8, "2024-01-06 00:00:00".into(), "ABC".into(), 3));
    let none = c
        .exec_iter("SELECT fi(id), fd(id), fs(id) FROM fw", ())
        .await
        .unwrap();
    let types: Vec<_> = none.columns_ref().iter().map(|c| c.column_type()).collect();
    none.drop_result().await.unwrap();
    assert_eq!(
        types,
        [MYSQL_TYPE_LONG, MYSQL_TYPE_DATETIME, MYSQL_TYPE_VAR_STRING]
    );

    let mut calls = Vec::new();
    for k in 0..24 {
        let mut c = srv.conn().await;
        calls.push(tokio::spawn(async move {
            for i in 0..10 {
                let sql = "SELECT m FROM fw WHERE id = ?";
                let id: i64 = c
                    .exec_first("SELECT fw1(?)", (k * 100 + i,))
                    .await
                    .unwrap()
                    .unwrap();
                let m: i32 = c.exec_first(sql, (id,)).await.unwrap().unwrap();
                assert_eq!(m, k * 100 + i);
            }
        }));
    }
    for call in calls {
        call.await.unwrap();
    }
    let count: i64 = c
        .query_first("SELECT COUNT(DISTINCT m) FROM fw")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 240);
}

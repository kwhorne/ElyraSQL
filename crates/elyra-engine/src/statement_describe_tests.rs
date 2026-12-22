//! What a prepare says of the columns of the newer query forms, and that a
//! read-only node or transaction takes the queries and refuses the writes.

use super::{Engine, Privilege, Session};
use elyra_core::ColumnType::{self, Decimal, Int, Text};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE pd (id INT, v VARCHAR(10), d DECIMAL(8,2), j JSON, KEY kv (v))",
        "CREATE TABLE pk (id INT PRIMARY KEY, w INT)",
        "INSERT INTO pd VALUES (1, 'a', 1.5, '[1,2]')",
        "INSERT INTO pk VALUES (1, 10)",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prepare_describes_them() {
    let (e, s) = engine().await;
    let cases: &[(&str, &[(&str, ColumnType)])] = &[
        ("TABLE pk", &[("id", Int), ("w", Int)]),
        (
            "VALUES ROW(1, 'abc'), ROW(2, NULL)",
            &[("column_0", Int), ("column_1", Text)],
        ),
        (
            "SELECT * FROM (VALUES ROW(1, 'a')) d (a, b) WHERE a > ?",
            &[("a", Int), ("b", Text)],
        ),
        (
            "SELECT id FROM pd USE INDEX (kv) WHERE v = ?",
            &[("id", Int)],
        ),
        (
            "SELECT t.* FROM pd, JSON_TABLE(pd.j, '$[*]' COLUMNS (o FOR ORDINALITY, \
             s VARCHAR(7) PATH '$', NESTED PATH '$' COLUMNS (n DECIMAL(6,2) PATH '$'))) t \
             WHERE t.o > ?",
            &[("o", Int), ("s", Text), ("n", Decimal(6, 2))],
        ),
        (
            "WITH q AS (SELECT id FROM pk) SELECT * FROM q",
            &[("id", Int)],
        ),
    ];
    for (sql, want) in cases {
        let schema = e.describe_query(sql, &s).await;
        let schema = schema.unwrap_or_else(|| panic!("{sql} is not described"));
        let got: Vec<_> = schema
            .columns
            .iter()
            .map(|c| (c.name.rsplit('.').next().unwrap(), c.ty.clone()))
            .collect();
        assert_eq!(got, *want, "{sql}");
    }
}

const WRITES: &[&str] = &[
    "REPLACE INTO pk SET id = 1",
    "INSERT INTO pk VALUES ROW(5, 6)",
    "INSERT INTO pk TABLE pk",
    "INSERT INTO pk (WITH q AS (SELECT 5 a, 6 b) SELECT * FROM q)",
    "WITH q AS (SELECT 1 a) DELETE FROM pk",
    "WITH q AS (SELECT 1 a) UPDATE pk SET w = 0",
    "WITH q AS (SELECT 1 a) DELETE pk FROM pk JOIN q ON pk.id = q.a",
    "WITH q AS (SELECT 1 a) UPDATE pk JOIN q ON pk.id = q.a SET w = 0",
    "UPDATE pd JOIN pk USING (id) SET pd.d = 1",
    "DELETE pd FROM pd JOIN pk USING (id)",
    "DELETE FROM p USING pd p JOIN pk",
];

const QUERIES: &[&str] = &[
    "TABLE pk",
    "VALUES ROW(1)",
    "SELECT * FROM pk USE INDEX (PRIMARY)",
    "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (x INT PATH '$')) t",
    "SELECT SQL_CALC_FOUND_ROWS * FROM pk LIMIT 1",
    "SAVEPOINT a",
];

/// A read-only node caps every account at `Read`, and refuses with 1105.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_node_refuses_the_writes() {
    let (e, s) = engine().await;
    let ddl = [
        "CREATE TABLE z AS TABLE pk",
        "CREATE TABLE z AS VALUES ROW(1)",
    ];
    for sql in WRITES.iter().chain(&ddl) {
        let code = e
            .execute(sql, Privilege::Read, &s)
            .await
            .err()
            .map(|e| e.mysql_code());
        assert_eq!(code, Some(1105), "{sql}");
    }
    for sql in QUERIES {
        let done = e.execute(sql, Privilege::Read, &s).await;
        assert!(done.is_ok(), "{sql}: {:?}", done.err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_transaction_refuses_the_writes() {
    let (e, s) = engine().await;
    let admin = Privilege::Admin;
    e.execute("START TRANSACTION READ ONLY", admin, &s)
        .await
        .unwrap();
    for sql in WRITES {
        let code = e
            .execute(sql, admin, &s)
            .await
            .err()
            .map(|e| e.mysql_code());
        assert_eq!(code, Some(1792), "{sql}");
    }
    for sql in QUERIES {
        let done = e.execute(sql, admin, &s).await;
        assert!(done.is_ok(), "{sql}: {:?}", done.err());
    }
}

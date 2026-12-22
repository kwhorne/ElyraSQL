//! DECIMAL, FLOAT and DOUBLE columns with `UNSIGNED`, `ZEROFILL` or `(M,D)` on
//! the wire: their metadata, and their values over the text and the binary
//! protocol, as MySQL 8.4.3 sends them.

#[allow(dead_code)]
mod common;

use common::TestServer;
use mysql_async::consts::ColumnFlags;
use mysql_async::{prelude::*, Row, Value};

/// The values of `row`, each as text or as the number the protocol carries.
fn values(row: Row) -> Vec<String> {
    row.unwrap()
        .into_iter()
        .map(|value| match value {
            Value::Bytes(text) => String::from_utf8(text).unwrap(),
            Value::NULL => "NULL".into(),
            Value::Int(i) => format!("int {i}"),
            Value::UInt(u) => format!("uint {u}"),
            Value::Double(f) => format!("double {f}"),
            other => format!("{other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn unsigned_and_zerofill_numbers_on_the_wire() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop(
        "CREATE TABLE n (a DECIMAL(5,2) UNSIGNED, d DECIMAL(6,2) ZEROFILL, f DOUBLE(8,2), \
         g FLOAT ZEROFILL, i INT(6) ZEROFILL, j DOUBLE(8,2) ZEROFILL, s DECIMAL(5,2))",
    )
    .await
    .unwrap();
    c.query_drop("INSERT INTO n VALUES (1.5, 4.5, 5.5, 6.5, 7, 10.5, -1.5)")
        .await
        .unwrap();

    let sql = "SELECT a, d, f, g, i, j, s, a - 2, MAX(d) OVER (), d + 0 FROM n WHERE a > ?";
    let mut text = c.query_iter(sql.replace('?', "0")).await.unwrap();
    let text_columns = text.columns_ref().to_vec();
    let text_rows: Vec<Row> = text.collect().await.unwrap();
    drop(text);
    let mut binary = c.exec_iter(sql, (0,)).await.unwrap();
    let binary_columns = binary.columns_ref().to_vec();
    let binary_rows: Vec<Row> = binary.collect().await.unwrap();
    drop(binary);

    // UNSIGNED, ZEROFILL, decimals.
    let want = [
        (true, false, 2),
        (true, true, 2),
        (false, false, 2),
        (true, true, 31),
        (true, true, 0),
        (true, true, 2),
        (false, false, 2),
        (false, false, 2),
    ];
    for columns in [&text_columns, &binary_columns] {
        let got: Vec<_> = columns[..want.len()]
            .iter()
            .map(|column| {
                let flags = column.flags();
                (
                    flags.contains(ColumnFlags::UNSIGNED_FLAG),
                    flags.contains(ColumnFlags::ZEROFILL_FLAG),
                    column.decimals(),
                )
            })
            .collect();
        assert_eq!(got, want);
    }
    let lengths: Vec<u32> = [0, 1, 2, 5, 6]
        .iter()
        .map(|i| text_columns[*i].column_length())
        .collect();
    assert_eq!(lengths, [6, 7, 8, 8, 7]);

    let row = values(text_rows.into_iter().next().unwrap());
    assert_eq!(
        row,
        [
            "1.50",
            "0004.50",
            "5.50",
            "0000000006.5",
            "000007",
            "00010.50",
            "-1.50",
            "-0.50",
            "4.50",
            "4.50"
        ]
    );
    let row = values(binary_rows.into_iter().next().unwrap());
    assert_eq!(row[1], "0004.50");
    assert_eq!(row[2], "double 5.5");
    assert_eq!(row[3], "double 6.5");
    assert!(["int 7", "uint 7"].contains(&row[4].as_str()), "{}", row[4]);
    assert_eq!(row[5], "double 10.5");
}

/// The column itself has its zeros wherever it comes from, an expression over
/// it has not.
#[tokio::test]
async fn a_zerofill_column_keeps_its_zeros_through_a_view_and_a_group() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE n (d DECIMAL(6,2) ZEROFILL, i INT(5) ZEROFILL)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO n VALUES (4.5, 123456), (4.5, 123456)")
        .await
        .unwrap();
    c.query_drop("CREATE VIEW v AS SELECT d FROM n")
        .await
        .unwrap();
    for (sql, want) in [
        ("SELECT d FROM v LIMIT 1", "0004.50"),
        ("SELECT DISTINCT d FROM n", "0004.50"),
        ("SELECT d FROM n GROUP BY d", "0004.50"),
        ("SELECT q.d FROM (SELECT d FROM n) q LIMIT 1", "0004.50"),
        ("SELECT i FROM n LIMIT 1", "123456"),
        ("SELECT IFNULL(d, 0) FROM n LIMIT 1", "4.50"),
        ("SELECT d FROM n UNION SELECT 4.5", "4.50"),
        ("SELECT (SELECT d FROM n LIMIT 1)", "4.50"),
    ] {
        let got: Option<String> = c.query_first(sql).await.unwrap();
        assert_eq!(got.as_deref(), Some(want), "{sql}");
    }
}

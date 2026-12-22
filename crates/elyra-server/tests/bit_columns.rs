//! BIT columns on the wire: type BIT and the value's bytes, in the text and
//! the binary protocol, as MySQL 8.4.3 sends them.

#[allow(dead_code)]
mod common;

use common::TestServer;
use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::{prelude::*, Row, Value};

#[tokio::test]
async fn bits_are_sent_as_bytes_in_both_protocols() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;
    c.query_drop("CREATE TABLE b (id INT PRIMARY KEY, a BIT(4), w BIT(64), o BIT, n BIT(9))")
        .await
        .unwrap();
    // As text, as a number and as bytes: a parameter of a driver that reads
    // a BIT column writes it back.
    c.query_drop("INSERT INTO b VALUES (1, 5, 18446744073709551615, b'1', 257)")
        .await
        .unwrap();
    c.exec_drop(
        "INSERT INTO b VALUES (?, ?, ?, ?, ?)",
        (2, 5, u64::MAX, vec![1u8], vec![1u8, 1]),
    )
    .await
    .unwrap();

    let sql = "SELECT a, w, o, n, a + 0, w + 0, NULL FROM b WHERE id = ?";
    let bytes = |bytes: &[u8]| Value::Bytes(bytes.to_vec());
    for id in [1, 2] {
        let mut text = c
            .query_iter(sql.replace('?', &id.to_string()))
            .await
            .unwrap();
        let text_columns = text.columns_ref().to_vec();
        let text_row: Row = text.collect().await.unwrap().remove(0);
        drop(text);
        let mut binary = c.exec_iter(sql, (id,)).await.unwrap();
        let binary_columns = binary.columns_ref().to_vec();
        let binary_row: Row = binary.collect().await.unwrap().remove(0);
        drop(binary);

        for columns in [&text_columns, &binary_columns] {
            for (column, length) in columns.iter().zip([4, 64, 1, 9]) {
                assert_eq!(column.column_type(), ColumnType::MYSQL_TYPE_BIT);
                assert_eq!(column.column_length(), length);
                assert!(column.flags().contains(ColumnFlags::UNSIGNED_FLAG));
            }
            assert_eq!(columns[4].column_type(), ColumnType::MYSQL_TYPE_LONGLONG);
        }
        let bits = [bytes(&[5]), bytes(&[0xff; 8]), bytes(&[1]), bytes(&[1, 1])];
        let text_row = text_row.unwrap();
        let binary_row = binary_row.unwrap();
        assert_eq!(text_row[..4], bits);
        assert_eq!(binary_row[..4], bits);
        assert_eq!(
            text_row[4..6],
            [bytes(b"5"), bytes(b"18446744073709551615")]
        );
        assert_eq!(text_row[6], Value::NULL);
        assert_eq!(binary_row[6], Value::NULL);
    }
}

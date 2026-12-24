//! What `information_schema` tells an account of data and routines it may not
//! read, itself and through a materialized view, which the server refreshes
//! with all its rights.

use super::routine_privilege_tests::Server;

#[tokio::test(flavor = "multi_thread")]
async fn statistics_show_no_values_of_a_column_the_account_may_not_read() {
    const VALUES: &str = "SELECT column_name, max_value FROM \
                          information_schema.column_statistics ORDER BY 1";
    let mut s = Server::new(&[
        "CREATE TABLE t (id INT PRIMARY KEY, secret INT)",
        "INSERT INTO t VALUES (1, 4711)",
        "ANALYZE TABLE t",
        "CREATE USER nobody IDENTIFIED BY 'longpassword1', col IDENTIFIED BY 'longpassword1', \
         tab IDENTIFIED BY 'longpassword1', writer IDENTIFIED BY 'longpassword1', \
         member IDENTIFIED BY 'longpassword1'",
        "CREATE ROLE rr",
        "GRANT SELECT ON t TO tab, rr",
        "GRANT SELECT (id) ON t TO col",
        "GRANT INSERT, UPDATE, DELETE ON *.* TO writer",
        "GRANT rr TO member",
    ])
    .await;
    s.check(&[
        ("root", VALUES, "id | 1; secret | 4711"),
        ("tab", VALUES, "id | 1; secret | 4711"),
        ("member", VALUES, "id | 1; secret | 4711"),
        ("col", VALUES, "id | 1"),
        ("nobody", VALUES, ""),
        ("writer", VALUES, ""),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_materialized_view_stores_no_rows_its_readers_may_not_see() {
    let mut s = Server::new(&[
        "CREATE PROCEDURE p() SELECT 'secret'",
        "CREATE USER maker IDENTIFIED BY 'longpassword1'",
        "GRANT CREATE, INSERT ON *.* TO maker",
    ])
    .await;
    for query in [
        "SELECT routine_definition FROM information_schema.routines",
        "SELECT specific_name FROM information_schema.parameters",
        "SELECT max_value FROM information_schema.column_statistics",
        "SELECT * FROM (SELECT routine_definition FROM information_schema.routines) q",
        "SELECT 1 a UNION SELECT routine_definition FROM information_schema.routines",
    ] {
        let sql = format!("CREATE MATERIALIZED VIEW m AS {query}");
        for user in ["maker", "root"] {
            let answer = s.run(user, &sql).await;
            assert!(
                answer.starts_with("ERR 1235"),
                "{user}> {sql}\n  -> {answer}"
            );
        }
    }
    s.check(&[(
        "maker",
        "CREATE MATERIALIZED VIEW m AS SELECT table_name FROM information_schema.tables",
        "",
    )])
    .await;
}

//! ENUM and SET columns are sorted by their numbers, the order their members
//! were declared in, not by their text. Every expected result is MySQL
//! 8.4.3's.

use super::table_definition_tests::check;

const EN: &str = "CREATE TABLE en (id INT PRIMARY KEY, g INT, e ENUM('x','m','b'), \
                  st SET('z','a','m'), KEY ke (e), KEY kg (g, e))";
const ROWS: &str = "INSERT INTO en VALUES (1,1,'b','m'),(2,1,'x','z'),(3,2,'m','a'),\
                    (4,2,NULL,'z,a'),(5,2,'x','m'),(6,1,'m','')";

#[tokio::test(flavor = "multi_thread")]
async fn every_order_by_takes_the_number() {
    check(&[
        (EN, "ok"),
        (ROWS, "ok"),
        ("SELECT id FROM en ORDER BY e, id", "4 2 5 3 6 1"),
        (
            "SELECT id FROM en ORDER BY e DESC, id DESC LIMIT 3",
            "1 6 3",
        ),
        ("SELECT id FROM en ORDER BY st, id", "6 2 3 4 1 5"),
        (
            "SELECT id, e AS k FROM en WHERE g = 1 ORDER BY k",
            "2,x 6,m 1,b",
        ),
        ("SELECT id, e FROM en WHERE g = 1 ORDER BY 2", "2,x 6,m 1,b"),
        ("SELECT id FROM en WHERE g = 1 ORDER BY e DESC LIMIT 1", "1"),
        (
            "SELECT e, COUNT(*) FROM en GROUP BY e ORDER BY e",
            "NULL,1 x,2 m,2 b,1",
        ),
        ("SELECT DISTINCT e FROM en ORDER BY e DESC", "b m x NULL"),
        (
            "SELECT id, RANK() OVER (ORDER BY e) FROM en ORDER BY id",
            "1,6 2,2 3,4 4,1 5,2 6,4",
        ),
        (
            "SELECT id, RANK() OVER (ORDER BY id) r FROM en ORDER BY e, id",
            "4,4 2,2 5,5 3,3 6,6 1,1",
        ),
        (
            "SELECT GROUP_CONCAT(id ORDER BY e, id) FROM en",
            "4,2,5,3,6,1",
        ),
        (
            "SELECT GROUP_CONCAT(DISTINCT e ORDER BY e DESC) FROM en",
            "b,m,x",
        ),
        (
            "SELECT x.id FROM en x JOIN en y ON x.id = y.id + 1 ORDER BY y.e, x.id",
            "5 3 6 4 2",
        ),
        (
            "SELECT id FROM (SELECT id, e FROM en) q ORDER BY e, id",
            "4 2 5 3 6 1",
        ),
        // As anything but the column itself it is its text, and so are the
        // columns of a UNION.
        ("SELECT id FROM en ORDER BY CONCAT(e), id", "4 1 3 6 2 5"),
        (
            "SELECT id FROM en ORDER BY IFNULL(e, 'm'), id",
            "1 3 4 6 2 5",
        ),
        (
            "SELECT e FROM en UNION SELECT 'c' ORDER BY e",
            "NULL b c m x",
        ),
        ("SELECT id FROM en WHERE e < 'm' ORDER BY id", "1"),
        ("SELECT MAX(e) OVER () FROM en LIMIT 1", "x"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_take_the_first_row_by_number() {
    check(&[
        (EN, "ok"),
        (ROWS, "ok"),
        ("DELETE FROM en ORDER BY e DESC, id LIMIT 1", "ok"),
        ("SELECT id FROM en ORDER BY id", "2 3 4 5 6"),
        (
            "UPDATE en SET id = id + 10 WHERE g = 2 AND e IS NOT NULL ORDER BY e LIMIT 1",
            "ok",
        ),
        ("SELECT id FROM en ORDER BY id", "2 3 4 6 15"),
        ("CREATE TABLE ek (e ENUM('x','m','b') PRIMARY KEY)", "ok"),
        ("INSERT INTO ek VALUES ('b'),('x'),('m')", "ok"),
        ("SELECT e FROM ek ORDER BY e", "x m b"),
        ("SELECT e FROM ek ORDER BY e DESC LIMIT 1", "b"),
        ("DELETE FROM ek ORDER BY e LIMIT 1", "ok"),
        ("SELECT e FROM ek ORDER BY e", "m b"),
    ])
    .await;
}

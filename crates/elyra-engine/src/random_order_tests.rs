//! `RAND(n)` and stored functions as columns and as sort keys: one value for
//! each row, shown and sorted by, drawn in the order MySQL draws them.
//! What MySQL 8.4.3 returned for the same statements.

use super::measured::check;

const SETUP: &[&str] = &[
    "CREATE TABLE ro (id INT PRIMARY KEY, a INT, v DOUBLE)",
    "INSERT INTO ro VALUES (1,3,0),(2,1,0),(3,2,0),(4,1,0),(5,3,0);",
];

#[tokio::test(flavor = "multi_thread")]
async fn rows_are_sorted_by_the_values_shown() {
    check(SETUP, &[
        ("SELECT id, RAND(5) r FROM ro ORDER BY r", "4,0.1479271511993624 3,0.15431178561813363 5,0.276700429876056 1,0.40613597483014313 2,0.8745439358749836"),
        ("SELECT id, RAND(5) r FROM ro ORDER BY 2 DESC", "2,0.8745439358749836 1,0.40613597483014313 5,0.276700429876056 3,0.15431178561813363 4,0.1479271511993624"),
        ("SELECT id, RAND(5) FROM ro ORDER BY RAND(5)", "4,0.1479271511993624 3,0.15431178561813363 5,0.276700429876056 1,0.40613597483014313 2,0.8745439358749836"),
        ("SELECT id, RAND(5) r FROM ro ORDER BY r LIMIT 2", "4,0.1479271511993624 3,0.15431178561813363"),
        ("SELECT id, RAND(5) r FROM ro ORDER BY r LIMIT 1, 2", "3,0.15431178561813363 5,0.276700429876056"),
        ("SELECT id FROM ro ORDER BY RAND(5)", "4 3 5 1 2"),
        ("SELECT id, RAND(5) r FROM ro ORDER BY a, r", "4,0.1479271511993624 2,0.8745439358749836 3,0.15431178561813363 5,0.276700429876056 1,0.40613597483014313"),
        ("SELECT id, RAND(5) r FROM ro ORDER BY id DESC", "5,0.40613597483014313 4,0.8745439358749836 3,0.15431178561813363 2,0.1479271511993624 1,0.276700429876056"),
        ("SELECT id, RAND(5) a, RAND(5) b FROM ro ORDER BY id LIMIT 3", "1,0.40613597483014313,0.40613597483014313 2,0.8745439358749836,0.8745439358749836 3,0.15431178561813363,0.15431178561813363"),
        ("SELECT id, FLOOR(RAND(5) * 10) r FROM ro ORDER BY r, id", "3,1 4,1 5,2 1,4 2,8"),
        ("SELECT id, RAND(id) r FROM ro ORDER BY r", "4,0.15595286540310166 1,0.40540353712197724 5,0.40613597483014313 2,0.6555866465490187 3,0.9057697559760601"),
        ("SELECT x.id, y.id, RAND(5) r FROM ro x JOIN ro y ON x.id = y.id WHERE x.id < 4 ORDER BY r", "3,3,0.15431178561813363 1,1,0.40613597483014313 2,2,0.8745439358749836"),
        ("SELECT * FROM (SELECT id, RAND(5) r FROM ro) x ORDER BY r", "4,0.1479271511993624 3,0.15431178561813363 5,0.276700429876056 1,0.40613597483014313 2,0.8745439358749836"),
        ("SELECT id, RAND(5) r, ROW_NUMBER() OVER (ORDER BY id) n FROM ro ORDER BY r", "4,0.1479271511993624,4 3,0.15431178561813363,3 5,0.276700429876056,5 1,0.40613597483014313,1 2,0.8745439358749836,2"),
        ("SELECT id, (SELECT RAND(5)) r FROM ro ORDER BY id;", "1,0.40613597483014313 2,0.8745439358749836 3,0.15431178561813363 4,0.1479271511993624 5,0.276700429876056"),
    ]).await;
}

/// A WHERE and a HAVING draw values of their own.
#[tokio::test(flavor = "multi_thread")]
async fn filters_draw_for_the_rows_they_read() {
    check(
        SETUP,
        &[
            ("SELECT id FROM ro WHERE RAND(5) > 0.3", "1 2"),
            (
                "SELECT id FROM ro WHERE RAND(5) > 0.3 ORDER BY id DESC",
                "5 4",
            ),
            (
                "SELECT id, RAND(5) r FROM ro WHERE id > 2 ORDER BY r",
                "5,0.15431178561813363 3,0.40613597483014313 4,0.8745439358749836",
            ),
            (
                "SELECT id, RAND(5) r FROM ro HAVING r > 0.3",
                "1,0.8745439358749836 5,0.8685023736846655",
            ),
            (
                "SELECT id, RAND(5) r FROM ro HAVING r > 0.3 ORDER BY r",
                "1,0.40613597483014313 2,0.8745439358749836",
            ),
            (
                "SELECT FLOOR(RAND(5) * 2) g, COUNT(*) FROM ro GROUP BY g ORDER BY g;",
                "0,4 1,1",
            ),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_draw_in_the_order_of_their_rows() {
    check(SETUP, &[
        ("UPDATE ro SET v = RAND(5) ORDER BY id DESC", ""),
        ("SELECT id, v FROM ro", "1,0.276700429876056 2,0.1479271511993624 3,0.15431178561813363 4,0.8745439358749836 5,0.40613597483014313"),
        ("UPDATE ro SET v = 9 ORDER BY RAND(5) LIMIT 2", ""),
        ("SELECT id FROM ro WHERE v = 9", "3 4"),
        ("DELETE FROM ro WHERE RAND(5) > 0.8", ""),
        ("SELECT id FROM ro", "1 3 4 5"),
        ("DELETE FROM ro ORDER BY RAND(5) LIMIT 2", ""),
        ("SELECT id FROM ro;", "1 3"),
    ]).await;
}

/// Its value is what is shown and sorted by; its own RAND(n) starts anew.
#[tokio::test(flavor = "multi_thread")]
async fn a_function_is_called_once_for_a_row() {
    check(SETUP, &[
        ("DROP FUNCTION IF EXISTS nth", ""),
        ("CREATE FUNCTION nth() RETURNS INT NO SQL BEGIN SET @z = @z + 1; RETURN @z; END", ""),
        ("SET @z = 0", ""),
        ("SELECT id, nth() f FROM ro ORDER BY f DESC", "5,5 4,4 3,3 2,2 1,1"),
        ("SET @z = @z + 0", ""),
        ("SELECT @z + 0", "5"),
        ("SET @z = 0", ""),
        ("SELECT id, nth() f FROM ro ORDER BY nth() DESC", "5,5 4,4 3,3 2,2 1,1"),
        ("SELECT @z + 0", "5"),
        ("SET @z = 0", ""),
        ("SELECT id, nth() f FROM ro ORDER BY a, id LIMIT 2", "2,1 4,2"),
        ("SELECT @z + 0", "2"),
        ("DROP FUNCTION nth", ""),
        ("CREATE FUNCTION nth() RETURNS DOUBLE NO SQL RETURN RAND(5)", ""),
        ("SELECT id, nth() = 0.40613597483014313, RAND(5) FROM ro ORDER BY id", "1,1,0.40613597483014313 2,1,0.8745439358749836 3,1,0.15431178561813363 4,1,0.1479271511993624 5,1,0.276700429876056"),
        ("DROP FUNCTION nth", ""),
    ]).await;
}

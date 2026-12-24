//! `@x := ...` within an expression: which rows assign, in what order, and
//! what a later read of the variable gives.
//! What MySQL 8.4.3 returned for the same statements, but for
//! those it refuses.

use super::measured::check;

const SETUP: &[&str] = &[
    "CREATE TABLE av (id INT PRIMARY KEY, g INT, v INT, d DECIMAL(6,2), s VARCHAR(10))",
    "INSERT INTO av VALUES (1,1,30,1.50,'c'),(2,1,10,2.25,'a'),(3,2,20,3.75,'e'),(4,2,50,0.50,'b'),(5,2,40,1.00,NULL);",
];

#[tokio::test(flavor = "multi_thread")]
async fn items_run_from_left_to_right() {
    check(
        SETUP,
        &[
            ("SET @x = 1", ""),
            ("SELECT @x := 5, @x + 1", "5,6"),
            ("SELECT @x, @x := @x * 2, @x, (@x := 3) + @x", "5,10,10,6"),
            ("SELECT @x := 7 LIMIT 0", ""),
            ("SELECT @x + 0", "3"),
            ("SELECT @n := 5, @n, @n + 1, @n / 2", "5,5,6,2.5"),
            (
                "SELECT CASE WHEN (@x := 4) > 3 THEN @x ELSE 0 END, @x + 1",
                "4,5",
            ),
            (
                "SELECT 0 AND (@x := 8), @x, 1 OR (@x := 9), @x, COALESCE(1, @x := 11), @x",
                "0,4,1,4,1,4",
            ),
            (
                "SELECT @x := 1 UNION ALL SELECT @x := @x + 5 UNION ALL SELECT @x + 0;",
                "1 6 6",
            ),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_are_numbered_in_their_order() {
    check(SETUP, &[
        ("SET @r = 0", ""),
        ("SELECT @r := @r + 1 AS n, id FROM av", "1,1 2,2 3,3 4,4 5,5"),
        ("SELECT @r + 0", "5"),
        ("SET @r = 0", ""),
        ("SELECT @r := @r + 1 AS n, id FROM av ORDER BY v", "1,2 2,3 3,1 4,5 5,4"),
        ("SELECT @r := @r + 1 AS n, z.v FROM (SELECT v FROM av ORDER BY v) z, (SELECT @r := 0) i", "1,10 2,20 3,30 4,40 5,50"),
        ("SELECT @r := @r + 1 AS n, z.v FROM (SELECT v FROM av) z, (SELECT @r := 0) i ORDER BY z.v DESC", "1,50 2,40 3,30 4,20 5,10"),
        ("SELECT @r := @r + 1 AS n, id FROM av JOIN (SELECT @r := 0) i ORDER BY v LIMIT 2", "1,2 2,3"),
        ("SELECT @r + 0", "2"),
        ("SELECT id, @t := @t + v AS total FROM av, (SELECT @t := 0) i ORDER BY id", "1,30 2,40 3,60 4,110 5,150"),
        ("SELECT id, @t := @t + d AS total FROM av, (SELECT @t := 0) i ORDER BY id", "1,1.5 2,3.75 3,7.5 4,8 5,9"),
        ("SET @r = 0", ""),
        ("SELECT id, @r := @r + 1 n FROM av HAVING n > 3 ORDER BY n", "4,4 5,5"),
        ("SET @r = 0", ""),
        ("SELECT id FROM av WHERE (@r := @r + 1) > 2", "3 4 5"),
        ("SET @r = 0", ""),
        ("SELECT * FROM (SELECT @r := @r + 1 n, id FROM av ORDER BY v DESC) q WHERE n <= 2", "1,4 2,5"),
        ("SET @r = 0", ""),
        ("WITH q AS (SELECT @r := @r + 1 n, id FROM av) SELECT * FROM q WHERE n > 3", "4,4 5,5"),
        ("SELECT @c := COUNT(*), @c + 1 FROM av;", "5,6"),
    ]).await;
}

/// FOUND_ROWS() counts the rows by another run.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_past_the_last_row_assigns_once() {
    check(
        SETUP,
        &[
            ("SET @r = 0", ""),
            (
                "SELECT id FROM av WHERE (@r := @r + 1) > 90 LIMIT 2 OFFSET 1",
                "",
            ),
            ("SELECT FOUND_ROWS(), @r + 0", "0,5"),
            ("SET @r = 0", ""),
            (
                "SELECT id, @r := @r + 1 n FROM av HAVING n > 3 LIMIT 5 OFFSET 4",
                "",
            ),
            ("SELECT @r + 0;", "5"),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_is_ranked_within_its_group() {
    check(SETUP, &[
        ("SET @r = 0, @p = 0", ""),
        ("SELECT id, g, @r := IF(@p = g, @r + 1, 1) rn, @p := g FROM av ORDER BY g, v DESC", "1,1,1,1 2,1,2,1 4,2,1,2 5,2,2,2 3,2,3,2"),
        ("SET @r = 0, @p = 0", ""),
        ("SELECT id, g, rn FROM (SELECT id, g, @r := IF(@p = g, @r + 1, 1) rn, @p := g x FROM (SELECT * FROM av ORDER BY g, v DESC) q) z WHERE rn <= 2;", "1,1,1 2,1,2 4,2,1 5,2,2"),
    ]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_assign_in_the_order_of_their_rows() {
    check(SETUP, &[
        ("SET @a = 0", ""),
        ("UPDATE av SET v = (@a := @a + 1) ORDER BY id DESC", ""),
        ("SELECT id, v FROM av", "1,5 2,4 3,3 4,2 5,1"),
        ("UPDATE av SET v = @a := @a + 1, g = @a * 2 WHERE id > 2 ORDER BY id DESC LIMIT 2", ""),
        ("SELECT id, v, g FROM av", "1,5,1 2,4,1 3,3,2 4,7,14 5,6,12"),
        ("UPDATE av, (SELECT @a := 100) i SET v = (@a := @a + 1)", ""),
        ("SELECT id, v FROM av", "1,101 2,102 3,103 4,104 5,105"),
        ("UPDATE av SET v := 5 WHERE id = 1", ""),
        ("SELECT v FROM av WHERE id = 1", "5"),
        ("INSERT INTO av (id, v) VALUES (@a := 10, @a + 1), (@a := @a + 1, @a)", ""),
        ("INSERT INTO av (id, v) SELECT @a := @a + 10, id FROM av WHERE id < 3 ORDER BY id DESC", ""),
        ("SELECT id, v FROM av WHERE id > 9;", "10,11 11,11 21,2 31,1"),
    ]).await;
}

/// So does one without a value, which is a string.
#[tokio::test(flavor = "multi_thread")]
async fn a_variable_keeps_the_type_it_started_with() {
    check(
        SETUP,
        &[
            ("SET @i = 1", ""),
            ("SELECT @i := 2.5, @i, @i + 1, @i + 1.0", "2.5,3,4,3.5"),
            ("SET @i = 1", ""),
            ("SELECT @i := '2.7', @i, @i + 1", "2.7,2,3"),
            ("SET @i = 1.5", ""),
            ("SELECT @i := 3, @i", "3,3"),
            ("SELECT @u1 := 5, @u1 + 1", "5,6"),
            (
                "SELECT @u2 := DATE '2024-01-02', @u2, LENGTH(@u2)",
                "2024-01-02,2024-01-02,10",
            ),
            ("SET @f = 2.5e0, @i = 1", ""),
            ("SELECT @i := @f, @i", "2.5,2"),
            ("SET @i = 5", ""),
            ("SET @i = NULL", ""),
            ("SELECT @i := 2.5, @i", "2.5,3"),
            ("SET @i = 1", ""),
            ("SELECT @i := 'a', @i, @i = 'a', @i + 1", "a,0,1,1"),
            ("SET @c := (@b := 5) + 1", ""),
            ("SELECT @b, @c;", "5,6"),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn prepared_statements_and_routines_assign() {
    check(SETUP, &[
        ("SET @r = 0, @by = 10", ""),
        ("PREPARE p FROM 'SELECT @r := @r + ? AS n, id FROM av ORDER BY v'", ""),
        ("EXECUTE p USING @by", "10,2 20,3 30,1 40,5 50,4"),
        ("EXECUTE p USING @by", "60,2 70,3 80,1 90,5 100,4"),
        ("SELECT @r + 0", "100"),
        ("DROP PROCEDURE IF EXISTS vp", ""),
        ("CREATE PROCEDURE vp() BEGIN DECLARE x INT DEFAULT 3; DECLARE y INT; SET y = (@q := x + 4); IF (@q := @q + 1) > 7 THEN SET @q = @q * 10; END IF; SET @y = y; END", ""),
        ("CALL vp()", ""),
        ("SELECT @y + 0, @q + 0", "7,80"),
        ("CALL vp()", ""),
        ("SELECT @y + 0, @q + 0", "7,80"),
        ("DROP PROCEDURE vp", ""),
        ("CREATE TRIGGER vt BEFORE INSERT ON av FOR EACH ROW SET NEW.v = (@t := @t + NEW.v)", ""),
        ("SET @t = 0", ""),
        ("INSERT INTO av (id, v) VALUES (20, 1), (21, 2), (22, 3)", ""),
        ("SELECT id, v FROM av WHERE id > 19", "20,1 21,3 22,6"),
        ("DROP TRIGGER vt;", ""),
    ]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn definitions_take_no_variables() {
    check(SETUP, &[
        ("SET @x = 3", ""),
        ("CREATE VIEW vv AS SELECT @x := 1", "!1351 View's SELECT contains a variable or parameter"),
        ("CREATE VIEW vv AS SELECT @x", "!1351 View's SELECT contains a variable or parameter"),
        ("CREATE TABLE vd (a INT DEFAULT (@x := 1))", "!3772 Default value expression of column 'a' cannot refer user or system variables."),
        ("CREATE TABLE vd (a INT DEFAULT (@x + 1))", "!3772 Default value expression of column 'a' cannot refer user or system variables."),
        ("CREATE TABLE vd (a INT, b INT AS (@x + a))", "!3772 Default value expression of column 'b' cannot refer user or system variables."),
        ("CREATE TABLE vd (a INT, CHECK (@x > a))", "!3816 An expression of a check constraint 'vd_chk_1' cannot refer to a user or system variable."),
        ("CREATE TABLE vd (a INT, CONSTRAINT ck CHECK ((@x := a) > 1))", "!3816 An expression of a check constraint 'ck' cannot refer to a user or system variable."),
        ("ALTER TABLE av ADD COLUMN n INT DEFAULT (@x)", "!3772 Default value expression of column 'n' cannot refer user or system variables."),
        ("ALTER TABLE av ADD CHECK (@x > v)", "!3816 An expression of a check constraint 'av_chk_1' cannot refer to a user or system variable."),
        ("ALTER TABLE av ALTER COLUMN v SET DEFAULT (@x)", "!3772 Default value expression of column 'v' cannot refer user or system variables."),
    ]).await;
}

/// Where MySQL's answer is by the plan it chooses, or ElyraSQL computes in
/// another order, there is an error and nothing is assigned.
#[tokio::test(flavor = "multi_thread")]
async fn other_places_are_refused() {
    use super::{measured::answer, Engine};
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in SETUP {
        answer(&e, &s, sql).await;
    }
    answer(&e, &s, "SET @x = 1").await;
    for sql in [
        "SELECT DISTINCT @x := v FROM av",
        "SELECT @x := @x + 1 FROM av GROUP BY g",
        "SELECT @x := @x + 1, ROW_NUMBER() OVER (ORDER BY id) FROM av",
        "SELECT id FROM av ORDER BY @x := v",
        "SELECT @x := @x + 1 n FROM av ORDER BY n * -1",
        "SELECT (SELECT @x := 5)",
        "SELECT id FROM av WHERE v IN (SELECT @x := v FROM av)",
        "SELECT 5 IN (5, @x := 6)",
        "SELECT @x := @x + 1 FROM av a JOIN av b ON a.id = b.id ORDER BY a.v",
        "SELECT a.id FROM av a JOIN av b ON a.id = b.id AND (@x := a.id) > 1",
        "SELECT SUM(v) FROM av HAVING (@x := 5) > 1",
        "WITH q AS (SELECT @x := @x + 1 n) SELECT * FROM q a, q b",
        "UPDATE av SET v = 1 WHERE (@x := v) > 1",
        "DELETE FROM av WHERE (@x := v) > 1",
        "INSERT INTO av (id) VALUES (1) ON DUPLICATE KEY UPDATE v = (@x := v)",
    ] {
        let got = answer(&e, &s, sql).await;
        assert!(got.starts_with("!1235 "), "{sql}: {got}");
        assert_eq!(answer(&e, &s, "SELECT @x + 0").await, "1", "{sql}");
    }
    assert_eq!(
        answer(&e, &s, "SELECT SUM(v), COUNT(*) FROM av").await,
        "150,5"
    );
}

/// With the other parts of the engine: a BIT is assigned as its number, an
/// ENUM as its text, and a number is written to an ENUM as a member's place.
#[tokio::test(flavor = "multi_thread")]
async fn bits_and_members_are_assigned_and_stored() {
    check(
        &[
            "CREATE TABLE mx (id INT PRIMARY KEY, e ENUM('x','m','b'), b BIT(6))",
            "INSERT INTO mx VALUES (1,'b',5),(2,'x',6),(3,'m',1)",
        ],
        &[
            ("SET @n := 0", ""),
            (
                "SELECT @n := @n + b, @p := b FROM mx ORDER BY id",
                "5,5 11,6 12,1",
            ),
            ("SET @n := 0", ""),
            (
                "SELECT @n := @n + 1, id, e FROM mx ORDER BY e",
                "1,2,x 2,3,m 3,1,b",
            ),
            ("SET @n := 0", ""),
            ("UPDATE mx SET e = (@n := @n + 1) ORDER BY id", ""),
            ("SELECT id, e FROM mx ORDER BY id", "1,x 2,m 3,b"),
            (
                "SELECT e, SUM(b) FROM mx GROUP BY e WITH ROLLUP",
                "x,5 m,6 b,1 NULL,12",
            ),
        ],
    )
    .await;
}

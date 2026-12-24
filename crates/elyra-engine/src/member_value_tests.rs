//! What is written to an ENUM or SET column, as a number or as text, and its
//! number where one is read. Every expected result is MySQL 8.4.3's.

use super::table_definition_tests::check;

#[tokio::test(flavor = "multi_thread")]
async fn a_value_is_stored_as_the_member_it_names() {
    check(&[
        (
            "CREATE TABLE en (id INT AUTO_INCREMENT PRIMARY KEY, e ENUM('p','q','2'), \
             s SET('a','b','2'))",
            "ok",
        ),
        // A number is the member's place, digits only when they name none.
        (
            "INSERT INTO en (e, s) VALUES (2, 2), ('2', '2'), (1, 3), (1+1, 4+1)",
            "ok",
        ),
        (
            "INSERT INTO en (e, s) VALUES (2.6, 2.4), (TRUE, TRUE), ('1', '3')",
            "ok",
        ),
        ("INSERT INTO en (e, s) VALUES (4, 1)", "error 1265"),
        ("INSERT INTO en (e, s) VALUES (1, 8)", "error 1265"),
        ("INSERT INTO en (e, s) VALUES (0, 0)", "error 1265"),
        ("INSERT INTO en (e, s) SELECT 2, 2", "ok"),
        ("INSERT INTO en (e, s) SELECT '2', '2'", "ok"),
        (
            "SELECT e, s FROM en ORDER BY id",
            "q,b 2,2 p,a,b q,a,2 q,b p,a p,a,b q,b 2,2",
        ),
        ("UPDATE en SET e = e + 1 WHERE id = 1", "ok"),
        ("SELECT e, e + 0 FROM en WHERE id = 1", "2,3"),
        ("SET sql_mode = ''", "ok"),
        (
            "INSERT INTO en VALUES (90, 4, 9), (91, 'nix', 'a,nix'), (92, 5, 'q')",
            "ok",
        ),
        (
            "SELECT e + 0, s FROM en WHERE id > 89 ORDER BY id",
            "0,a 0,a 0,",
        ),
        ("SET sql_mode = DEFAULT", "ok"),
        // The spelling is the declaration's.
        (
            "CREATE TABLE sp (e ENUM('p','Ærlig','é'), s SET('a','Ø','é'))",
            "ok",
        ),
        (
            "INSERT INTO sp VALUES ('P', 'é,A'), ('ærlig', 'ø,a,a'), ('E', 'e'), ('p  ', 'a ')",
            "ok",
        ),
        ("INSERT INTO sp VALUES (' p', 'a')", "error 1265"),
        (
            "SELECT e, e + 0, s, s + 0 FROM sp",
            "p,1,a,é,5 Ærlig,2,a,Ø,3 é,3,é,4 p,1,a,1",
        ),
        ("ALTER TABLE sp MODIFY e ENUM('ærlig','p','é')", "ok"),
        ("SELECT e, e + 0 FROM sp", "p,2 ærlig,1 é,3 p,2"),
        ("CREATE TABLE nu (n INT)", "ok"),
        ("INSERT INTO nu VALUES (2), (1)", "ok"),
        ("ALTER TABLE nu MODIFY n ENUM('p','q')", "ok"),
        ("SELECT n FROM nu", "q p"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declaration_is_checked_and_its_default_kept_as_declared() {
    check(&[
        ("CREATE TABLE d (e ENUM('p','q') DEFAULT 2)", "error 1067"),
        ("CREATE TABLE d (e ENUM('p') DEFAULT 'zz')", "error 1067"),
        (
            "CREATE TABLE d (s SET('a','b') DEFAULT 'a,c')",
            "error 1067",
        ),
        ("CREATE TABLE d (e ENUM('a','A'))", "error 1291"),
        ("CREATE TABLE d (e ENUM('a','a '))", "error 1291"),
        ("CREATE TABLE d (s SET('é','e'))", "error 1291"),
        ("CREATE TABLE d (s SET('a,b','c'))", "error 1367"),
        (
            "CREATE TABLE b1 (e ENUM('a','A') COLLATE utf8mb4_bin)",
            "ok",
        ),
        (
            "CREATE TABLE b2 (e ENUM('a','A')) COLLATE utf8mb4_bin",
            "ok",
        ),
        (
            "CREATE TABLE d (i INT, e ENUM('p','q ') DEFAULT 'P', s SET('a','b') DEFAULT 'b,a')",
            "ok",
        ),
        ("INSERT INTO d (i) VALUES (1)", "ok"),
        ("SELECT * FROM d", "1,p,a,b"),
        ("ALTER TABLE d ADD c ENUM('x','X')", "error 1291"),
        ("ALTER TABLE d MODIFY e ENUM('a','b','a')", "error 1291"),
        ("ALTER TABLE d ALTER e SET DEFAULT 'zz'", "error 1067"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_number_is_read_where_one_is_wanted() {
    check(&[
        (
            "CREATE TABLE q (e ENUM('a','b','7'), s SET('x','y'), i INT)",
            "ok",
        ),
        (
            "INSERT INTO q VALUES ('b','x,y',3), ('a','',1), (3,2,2), (NULL,NULL,NULL)",
            "ok",
        ),
        (
            "SELECT ABS(e), ROUND(e), TRUNCATE(e, 0), POW(e, 2), MOD(e, 2) FROM q",
            "2,2,2,4,0 1,1,1,1,1 3,3,3,9,1 NULL,NULL,NULL,NULL,NULL",
        ),
        (
            "SELECT CAST(e AS SIGNED), CONVERT(s, SIGNED), CAST(e AS CHAR) FROM q WHERE i > 1",
            "2,3,b 3,2,7",
        ),
        ("SELECT i FROM q WHERE e", "3 1 2"),
        ("SELECT i FROM q WHERE s", "3 2"),
        ("SELECT i FROM q WHERE NOT s", "1"),
        (
            "SELECT IF(e, 'j', 'n'), CASE WHEN s THEN 1 ELSE 0 END, e AND 1, s OR 0, NOT s FROM q",
            "j,1,1,1,0 j,0,1,0,1 j,1,1,1,0 n,0,NULL,NULL,NULL",
        ),
        ("SELECT SUM(DISTINCT e), SUM(s) FROM q", "6,5"),
        (
            "SELECT SUM(e) OVER (ORDER BY i) FROM q WHERE i > 0",
            "1 4 6",
        ),
        (
            "SELECT NULLIF(e, 2), SUBSTRING('abcdef', e) FROM q WHERE i > 0",
            "NULL,bcdef a,abcdef 7,cdef",
        ),
        // These read its text.
        ("SELECT HEX(e), CONV(e, 10, 2) FROM q WHERE i = 2", "37,111"),
        ("CREATE TABLE em (e ENUM('','a'))", "ok"),
        ("INSERT INTO em VALUES (''), (1), ('a')", "ok"),
        ("SELECT e + 0 FROM em", "1 1 2"),
        // Members that differ in case only.
        (
            "CREATE TABLE eb (e ENUM('a','A') COLLATE utf8mb4_bin)",
            "ok",
        ),
        ("INSERT INTO eb VALUES ('A'), ('a'), (2)", "ok"),
        ("SELECT e, e + 0 FROM eb ORDER BY e", "a,1 A,2 A,2"),
        ("SELECT e FROM eb WHERE e = 'a'", "a"),
    ])
    .await;
}

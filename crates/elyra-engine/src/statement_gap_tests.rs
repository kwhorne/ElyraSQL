//! Forms of SELECT, INSERT, UPDATE and DELETE that were refused, or answered
//! with something else. Every expected answer is MySQL 8.4's.

use super::recorded::check;

/// `ALL` pairs rows off, one on the right for one on the left.
#[tokio::test(flavor = "multi_thread")]
async fn set_operations_count_copies() {
    check(&[
        ("CREATE TABLE sa (a INT, b VARCHAR(5))", "ok 0"),
        (
            "INSERT INTO sa VALUES (1,'x'),(1,'X'),(1,'y'),(2,'x'),(NULL,NULL),(NULL,NULL)",
            "ok 6",
        ),
        (
            "SELECT a FROM sa EXCEPT ALL SELECT 1 ORDER BY 1",
            "NULL NULL 1 1 2",
        ),
        (
            "SELECT a FROM sa EXCEPT ALL SELECT NULL ORDER BY 1",
            "NULL 1 1 1 2",
        ),
        ("SELECT a FROM sa EXCEPT SELECT 1 ORDER BY 1", "NULL 2"),
        ("SELECT a FROM sa INTERSECT ALL SELECT 1", "1"),
        (
            "SELECT a FROM sa INTERSECT ALL (SELECT 1 UNION ALL SELECT 1 UNION ALL SELECT 3)",
            "1 1",
        ),
        (
            "SELECT a FROM sa INTERSECT SELECT a FROM sa ORDER BY 1",
            "NULL 1 2",
        ),
        (
            "SELECT COUNT(*) FROM (SELECT b FROM sa EXCEPT ALL SELECT 'X') t",
            "5",
        ),
    ])
    .await;
}

/// `c = DEFAULT` and `DEFAULT(c)` in the writes.
#[tokio::test(flavor = "multi_thread")]
async fn defaults_as_values() {
    check(&[
        ("CREATE TABLE dv (id INT PRIMARY KEY AUTO_INCREMENT, nn INT NOT NULL, df INT DEFAULT 4, ex INT DEFAULT (1+2), g INT AS (df*2), s VARCHAR(5) NOT NULL DEFAULT 'q', nl INT)", "ok 0"),
        ("INSERT INTO dv (nn) VALUES (1),(2)", "ok 2"),
        ("UPDATE dv SET df = 9, ex = 9, s = 'z', nl = 9", "ok 2"),
        ("UPDATE dv SET df = DEFAULT, ex = DEFAULT, s = DEFAULT, nl = DEFAULT, g = DEFAULT WHERE id = 2", "ok 1"),
        ("SELECT * FROM dv", "1,1,9,9,18,z,9 2,2,4,3,8,q,NULL"),
        ("UPDATE dv SET nn = DEFAULT WHERE id = 2", "error 1364"),
        ("UPDATE dv SET nl = DEFAULT(nn)", "error 1364"),
        ("UPDATE dv SET nl = DEFAULT(g)", "error 1364"),
        ("UPDATE dv SET nl = DEFAULT(ex)", "error 3773"),
        ("UPDATE dv SET nl = DEFAULT(nosuch)", "error 1054"),
        ("UPDATE dv SET nl = DEFAULT(df) * 10 + DEFAULT(id) WHERE id = 1", "ok 1"),
        ("UPDATE dv a JOIN dv b ON a.id = b.id SET a.df = DEFAULT, a.s = DEFAULT(a.s), a.nn = DEFAULT(a.df) + b.nn WHERE a.id = 1", "ok 1"),
        ("SELECT * FROM dv WHERE id = 1", "1,5,4,9,8,q,40"),
        ("UPDATE IGNORE dv SET nn = DEFAULT WHERE id = 1", "ok 1"),
        ("SHOW WARNINGS", "Warning,1364,Field 'nn' doesn't have a default value"),
        ("INSERT INTO dv (id, nn) VALUES (2, 1) ON DUPLICATE KEY UPDATE df = 1, nl = DEFAULT(df) + 1, s = DEFAULT", "ok 2"),
        ("INSERT INTO dv (id, nn) VALUES (2, 1) ON DUPLICATE KEY UPDATE nn = DEFAULT", "error 1364"),
        ("INSERT INTO dv (nn, df, s) VALUES (DEFAULT(df) + 1, DEFAULT(nl), DEFAULT(s))", "ok 1"),
        ("INSERT INTO dv (nn) VALUES (DEFAULT(nn))", "error 1364"),
        ("SELECT * FROM dv WHERE id > 1", "2,2,1,3,2,q,5 3,5,NULL,3,NULL,q,NULL"),
        ("UPDATE dv SET id = DEFAULT WHERE id = 3", "ok 1"),
        ("SELECT id FROM dv ORDER BY id", "0 1 2"),
        ("SET @d = 7", "ok 0"),
        ("PREPARE q FROM 'UPDATE dv SET df = DEFAULT, nl = ? WHERE id = 2'", "ok 0"),
        ("EXECUTE q USING @d", "ok 1"),
        ("SELECT df, nl FROM dv WHERE id = 2", "4,7"),
    ])
    .await;
}

/// A generated column is computed: only DEFAULT can be given to it.
#[tokio::test(flavor = "multi_thread")]
async fn values_for_generated_columns() {
    check(&[
        (
            "CREATE TABLE gv (a INT, g INT AS (a*2) STORED, v INT AS (a+1) VIRTUAL)",
            "ok 0",
        ),
        ("INSERT INTO gv VALUES (1, DEFAULT, DEFAULT)", "ok 1"),
        ("INSERT INTO gv VALUES (1, 2, DEFAULT)", "error 3105"),
        (
            "INSERT INTO gv (a, g) VALUES (1, DEFAULT), (1, NULL)",
            "error 3105",
        ),
        ("INSERT IGNORE INTO gv (a, v) VALUES (1, 2)", "error 3105"),
        ("REPLACE INTO gv SET a = 1, v = 2", "error 3105"),
        (
            "PREPARE q FROM 'INSERT INTO gv (a, g) VALUES (1, 2)'",
            "error 3105",
        ),
        ("UPDATE gv SET g = 2", "error 3105"),
        ("UPDATE gv SET v = NULL, a = 3", "error 3105"),
        (
            "UPDATE gv x JOIN (SELECT 1 o) y SET x.g = y.o",
            "error 3105",
        ),
        ("UPDATE gv SET g = DEFAULT, a = 3", "ok 1"),
        ("SELECT * FROM gv", "3,6,4"),
    ])
    .await;
}

/// `DELETE [LOW_PRIORITY] [QUICK] [IGNORE]`.
#[tokio::test(flavor = "multi_thread")]
async fn delete_modifiers() {
    let held = "Warning,1451,Cannot delete or update a parent row: a foreign key constraint fails (`elyra`.`dc`, CONSTRAINT `dc_ibfk_1` FOREIGN KEY (`pid`) REFERENCES `dp` (`id`))";
    check(&[
        ("CREATE TABLE dp (id INT PRIMARY KEY)", "ok 0"),
        ("CREATE TABLE dc (id INT PRIMARY KEY, pid INT, FOREIGN KEY (pid) REFERENCES dp (id))", "ok 0"),
        ("INSERT INTO dp VALUES (1),(2),(3),(4),(5)", "ok 5"),
        ("INSERT INTO dc VALUES (1,2)", "ok 1"),
        ("DELETE LOW_PRIORITY FROM dp WHERE id = 5", "ok 1"),
        ("DELETE QUICK FROM dp WHERE id = 2", "error 1451"),
        ("DELETE IGNORE FROM dp ORDER BY id LIMIT 2", "ok 1"),
        ("SHOW WARNINGS", held),
        ("SELECT * FROM dp ORDER BY id", "2 3 4"),
        ("WITH x AS (SELECT 3 i) DELETE IGNORE FROM dp WHERE id IN (SELECT i FROM x)", "ok 1"),
        ("DELETE LOW_PRIORITY QUICK IGNORE p.* FROM dp p JOIN (SELECT 1 o) y", "ok 1"),
        ("SHOW WARNINGS", held),
        ("DELETE IGNORE dp, dc FROM dp JOIN dc ON dc.pid = dp.id", "ok 1"),
        ("SELECT (SELECT COUNT(*) FROM dp), (SELECT COUNT(*) FROM dc)", "1,0"),
        // What a cascade reaches holds a row too, and a row the statement
        // changed before it gets to it goes with its index entries.
        ("CREATE TABLE tr (id INT PRIMARY KEY, up INT, KEY (up), FOREIGN KEY (up) REFERENCES tr (id) ON DELETE SET NULL)", "ok 0"),
        ("INSERT INTO tr VALUES (1,NULL),(2,1),(3,2)", "ok 3"),
        ("DELETE IGNORE FROM tr WHERE id < 3 ORDER BY id", "ok 2"),
        ("SELECT * FROM tr WHERE up IS NULL", "3,NULL"),
        // With a trigger that runs SQL, rows go one by one: the index entry of
        // one whose reference a delete before it set to NULL goes with it.
        ("CREATE TABLE tl (n INT)", "ok 0"),
        ("CREATE TRIGGER tg AFTER DELETE ON tr FOR EACH ROW INSERT INTO tl VALUES (OLD.id)", "ok 0"),
        ("INSERT INTO tr VALUES (1,NULL),(2,1)", "ok 2"),
        ("DELETE FROM tr ORDER BY id", "ok 3"),
        ("INSERT INTO tr VALUES (7,NULL)", "ok 1"),
        ("INSERT INTO tr VALUES (2,7)", "ok 1"),
        ("SELECT id, up FROM tr ORDER BY up LIMIT 5", "7,NULL 2,7"),
        ("SELECT n FROM tl ORDER BY n", "1 2 3"),
        // A conversion is a warning, not an error.
        ("CREATE TABLE ds (v VARCHAR(5))", "ok 0"),
        ("INSERT INTO ds VALUES ('x'),('7')", "ok 2"),
        ("DELETE FROM ds WHERE v = 7", "error 1292"),
        ("DELETE IGNORE FROM ds WHERE v = 7", "ok 1"),
        ("SHOW WARNINGS", "Warning,1292,Truncated incorrect DOUBLE value: 'x'"),
    ])
    .await;
}

/// Subqueries that read the row, in the arguments of aggregates.
#[tokio::test(flavor = "multi_thread")]
async fn correlated_subqueries_in_aggregates() {
    check(&[
        ("CREATE TABLE cd (id INT PRIMARY KEY, kind INT, budget INT)", "ok 0"),
        ("INSERT INTO cd VALUES (1,1,100),(2,1,200),(3,2,NULL)", "ok 3"),
        ("CREATE TABLE ce (id INT PRIMARY KEY, dept INT, pay DECIMAL(8,2))", "ok 0"),
        ("SELECT SUM((SELECT MAX(pay) FROM ce WHERE dept = d.id)) FROM cd d", "NULL"),
        ("INSERT INTO ce VALUES (1,1,10.50),(2,1,20.25),(3,2,5),(4,2,NULL)", "ok 4"),
        ("SELECT SUM(CASE WHEN EXISTS (SELECT 1 FROM ce WHERE dept = d.id) THEN 1 ELSE 0 END) FROM cd d", "2"),
        ("SELECT SUM((SELECT MAX(pay) FROM ce WHERE dept = d.id)) FROM cd d", "25.25"),
        ("SELECT SUM((SELECT MAX(pay) FROM ce WHERE dept = cd.id)) * 2 AS x, COUNT(*) FROM cd", "50.50,3"),
        ("SELECT SUM(id IN (SELECT dept FROM ce WHERE pay > budget / 20)) FROM cd", "1"),
        ("SELECT COUNT((SELECT pay FROM ce WHERE ce.id = budget / 100)) FROM cd", "2"),
        ("SELECT kind, SUM((SELECT COUNT(*) FROM ce WHERE dept = d.id)) n, MAX(d.id) FROM cd d GROUP BY kind ORDER BY n DESC", "1,4,2 2,0,3"),
        ("SELECT kind, SUM((SELECT COUNT(*) FROM ce WHERE dept = d.id)) n FROM cd d GROUP BY kind HAVING n > 0 AND COUNT(*) > 1", "1,4"),
        ("SELECT kind, SUM((SELECT COUNT(*) FROM ce WHERE dept = d.id)) n FROM cd d GROUP BY kind WITH ROLLUP", "1,4 2,0 NULL,4"),
        ("SELECT SUM((SELECT COUNT(*) FROM ce WHERE dept = d.id)) FROM cd d WHERE EXISTS (SELECT 1 FROM ce WHERE dept = d.id AND pay > 6)", "2"),
        ("SELECT d.kind, SUM((SELECT MAX(pay) FROM ce WHERE dept = d.id) - e.pay) FROM cd d JOIN ce e ON e.dept = d.id GROUP BY d.kind", "1,9.75"),
        ("SELECT GROUP_CONCAT((SELECT MIN(id) FROM ce WHERE dept = d.id) ORDER BY d.id DESC) FROM cd d", "3,1"),
        ("SELECT SUM((SELECT 2)) FROM cd", "6"),
    ])
    .await;
}

/// `VALUE` for `VALUES`, ODBC's escapes, and JSON that is none.
#[tokio::test(flavor = "multi_thread")]
async fn other_forms() {
    check(&[
        ("CREATE TABLE vf (a INT, value INT)", "ok 0"),
        ("INSERT INTO vf VALUE (1, 2), (3, 4)", "ok 2"),
        ("INSERT INTO vf (a, value) VALUE (5, 6)", "ok 1"),
        ("REPLACE vf(value) VALUE (7)", "ok 1"),
        ("INSERT INTO vf VALUE ROW(1, 2)", "error 1064"),
        ("SELECT * FROM vf ORDER BY value", "1,2 3,4 5,6 NULL,7"),
        ("CREATE TABLE value (a INT)", "ok 0"),
        ("INSERT INTO value (a) VALUES (1)", "ok 1"),
        ("INSERT INTO value VALUE (2)", "ok 1"),
        ("SELECT x.a, y.a FROM {OJ vf x LEFT OUTER JOIN value y ON y.a = x.a} WHERE x.a IS NOT NULL ORDER BY 1", "1,1 3,NULL 5,NULL"),
        ("SELECT x.a FROM {oj vf x LEFT JOIN value y ON y.a = x.a LEFT JOIN value z ON z.a = y.a}, value v WHERE z.a = v.a", "1"),
        ("SELECT {d '2020-01-31'} + INTERVAL 1 DAY, {t '10:00:00'}, { ts '2020-01-01 10:00:00' }", "2020-02-01,10:00:00,2020-01-01 10:00:00"),
        ("SELECT 1 FROM {xx value}", "error 1064"),
        ("CREATE TABLE oj (j JSON)", "ok 0"),
        ("INSERT INTO oj VALUES ('{ \"d\": {\"ts\": 1}}')", "ok 1"),
        ("INSERT INTO oj VALUES ('{')", "error 3140"),
        ("INSERT IGNORE INTO oj VALUES ('')", "error 3140"),
        ("UPDATE oj SET j = '[1,'", "error 3140"),
        ("SELECT * FROM oj", "{\"d\": {\"ts\": 1}}"),
    ])
    .await;
}

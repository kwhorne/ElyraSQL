"""SELECT, INSERT, UPDATE and DELETE cases for the MySQL differential harness.

Run by mysql_diff.py. Every case starts from the fixture below on a connection
of its own, so cases do not depend on each other or on their order. MySQL is the
reference: no expected rows are written down here.

To add a case, append a tuple to SELECT_CASES or WRITE_CASES. A query that
returns several rows needs an ORDER BY that leaves no ties.
"""

# ---- fixture ---------------------------------------------------------------

# In the order they can be created; dropped in reverse, for the foreign key.
TABLES = {
    "dept": (
        "CREATE TABLE dept (id INT PRIMARY KEY, name VARCHAR(20), budget INT)",
        "INSERT INTO dept VALUES (1,'Sales',100),(2,'Dev',200),(3,'Empty',NULL)",
    ),
    "emp": (
        "CREATE TABLE emp (id INT PRIMARY KEY AUTO_INCREMENT, name VARCHAR(20) NOT NULL,"
        " dept_id INT, salary DECIMAL(10,2), hired DATE, boss INT,"
        " UNIQUE KEY name (name), KEY dept_id (dept_id))",
        "INSERT INTO emp VALUES (1,'Ann',1,5000.00,'2020-01-15',NULL),"
        "(2,'Bob',1,4000.50,'2021-06-01',1),(3,'Cid',2,4000.50,'2021-06-01',1),"
        "(4,'Dee',2,NULL,NULL,3),(5,'Eve',NULL,3000.00,'2023-12-31',3)",
    ),
    # No key, with a duplicate row and NULLs.
    "lg": (
        "CREATE TABLE lg (a INT, b VARCHAR(10))",
        "INSERT INTO lg VALUES (1,'x'),(1,'x'),(2,'y'),(2,NULL),(NULL,'z')",
    ),
    "ty": (
        "CREATE TABLE ty (id INT PRIMARY KEY AUTO_INCREMENT, ti TINYINT, un INT UNSIGNED,"
        " vc VARCHAR(5), en ENUM('a','b','c'), st SET('x','y','z'), js JSON, dt DATETIME,"
        " nn INT NOT NULL DEFAULT 7, gen INT AS (nn * 2) STORED,"
        " CONSTRAINT nn_pos CHECK (nn >= 0))",
        "INSERT INTO ty (id,ti,un,vc,en,st,js,dt,nn) VALUES"
        " (1,1,10,'one','a','x,z','{\"k\": 1, \"l\": [1, 2]}','2024-01-31 10:20:30',1),"
        " (2,-5,20,'two','c','y','{\"k\": 2}','2024-02-29 00:00:00',2),"
        " (3,NULL,NULL,NULL,NULL,NULL,NULL,NULL,3)",
    ),
    "pa": ("CREATE TABLE pa (id INT PRIMARY KEY)", "INSERT INTO pa VALUES (1),(2),(3)"),
    "ch": (
        "CREATE TABLE ch (id INT PRIMARY KEY, c_id INT, n_id INT, r_id INT,"
        " CONSTRAINT fc FOREIGN KEY (c_id) REFERENCES pa (id) ON DELETE CASCADE ON UPDATE CASCADE,"
        " CONSTRAINT fn FOREIGN KEY (n_id) REFERENCES pa (id) ON DELETE SET NULL ON UPDATE SET NULL,"
        " CONSTRAINT fr FOREIGN KEY (r_id) REFERENCES pa (id))",
        "INSERT INTO ch VALUES (1,1,NULL,NULL),(2,NULL,1,NULL),(3,2,2,3)",
    ),
}

# How the content of a table is read after a write.
STATE = {t: f"SELECT * FROM {t} ORDER BY id" for t in TABLES}
STATE["lg"] = "SELECT * FROM lg ORDER BY a, b"

# ---- SELECT ----------------------------------------------------------------

# (category, sql or list of sql[, expected MySQL error of the last statement])
SELECT_CASES = [
    # select list
    ("select", "SELECT 1 FROM DUAL"),
    ("select", "SELECT *, id + 1 FROM dept ORDER BY id"),
    ("select", "SELECT id FROM emp WHERE id = 1 || id = 3 ORDER BY id"),
    ("select", "SELECT id FROM emp WHERE id > 1 && id < 4 ORDER BY id"),
    ("select", "SELECT id FROM emp WHERE hired = 20210601 || hired > 20230000 ORDER BY id"),
    ("select", "SELECT x.d FROM (SELECT TIMESTAMP(hired) d FROM emp LIMIT 9) x WHERE x.d > 20210601 ORDER BY 1"),
    ("json", "SELECT JSON_EXTRACT('{\"a\": [1, {\"b\": 2}], \"b\": 3}', '$**.b', '$.a[last]', '$.a[0 to 1]')"),
    ("json", "SELECT JSON_SET('[1, 2]', '$[last]', 9), JSON_REMOVE('[1, 2, 3]', '$[last-1]'), JSON_VALUE('[5]', '$[*]')"),
    ("select", "SELECT e.*, d.name FROM emp e JOIN dept d ON d.id = e.dept_id ORDER BY e.id"),
    ("select", "SELECT ALL dept_id FROM emp ORDER BY id"),
    ("select", "SELECT DISTINCT dept_id, salary IS NULL FROM emp ORDER BY 1, 2"),
    ("select", "SELECT DISTINCTROW salary FROM emp ORDER BY salary"),
    ("select", "SELECT DISTINCT * FROM lg ORDER BY a, b"),
    ("select", "SELECT SQL_NO_CACHE HIGH_PRIORITY SQL_BUFFER_RESULT id FROM emp ORDER BY id"),
    ("select", "SELECT name 'quoted alias', id AS `back tick` FROM dept ORDER BY id"),
    ("select", "SELECT /*! 1, */ 2"),
    ("select", "SELECT nosuch FROM emp", 1054),
    ("select", "SELECT id FROM nosuch", 1146),
    ("select", "SELECT id FROM emp JOIN dept ON dept_id = dept.id", 1052),
    # WHERE
    ("where", "SELECT id FROM emp WHERE dept_id = 1 AND salary > 4500 OR boss = 3 ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE dept_id = 1 XOR salary < 4500 ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE NOT (dept_id = 1) ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE dept_id <=> NULL"),
    ("where", "SELECT id FROM emp WHERE salary IS NOT NULL AND hired IS NULL"),
    ("where", "SELECT id FROM emp WHERE (salary > 4000) IS NOT TRUE ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE (salary > 4000) IS UNKNOWN"),
    ("where", "SELECT id FROM emp WHERE id NOT BETWEEN 2 AND 4 ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE dept_id NOT IN (2, NULL)"),
    ("where", "SELECT id FROM emp WHERE dept_id IN (1, NULL) ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE (dept_id, boss) IN ((1, 1), (2, 3)) ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE (dept_id, id) > (1, 1) ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE name LIKE '_e%' ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE name NOT LIKE '%e%' ORDER BY id"),
    ("where", "SELECT 'a%c' LIKE 'a|%c' ESCAPE '|', 'abc' LIKE 'a|%c' ESCAPE '|'"),
    ("where", "SELECT id FROM emp WHERE name REGEXP '^[a-c]' ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE hired >= '2021-01-01' AND hired < '2021-01-01' + INTERVAL 1 YEAR ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE hired BETWEEN DATE '2020-01-01' AND DATE '2021-12-31' ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE YEAR(hired) = 2021 ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE id = '3'"),
    ("where", "SELECT id FROM emp WHERE boss ORDER BY id"),
    ("where", "SELECT id FROM emp WHERE COUNT(*) > 1", 1111),
    # column types
    ("types", "SELECT id, en, en + 0, st, st + 0 FROM ty ORDER BY id"),
    ("types", "SELECT id FROM ty ORDER BY en DESC"),
    ("types", "SELECT id FROM ty WHERE en = 'c' OR FIND_IN_SET('z', st) ORDER BY id"),
    ("types", "SELECT id, js->'$.k', js->>'$.k', JSON_EXTRACT(js, '$.l[1]') FROM ty ORDER BY id"),
    ("types", "SELECT id FROM ty WHERE js->'$.k' = 2"),
    ("types", "SELECT id FROM ty WHERE 2 MEMBER OF (js->'$.l')"),
    ("types", "SELECT dt + INTERVAL 1 MONTH, DATE(dt), TIME(dt) FROM ty WHERE id < 3 ORDER BY id"),
    ("types", "SELECT un - 15 FROM ty WHERE id = 1", 1690),
    # ORDER BY, LIMIT
    ("order", "SELECT id, name FROM emp ORDER BY salary DESC, name"),
    ("order", "SELECT id FROM emp ORDER BY dept_id IS NULL, dept_id DESC, id"),
    ("order", "SELECT name AS n FROM emp ORDER BY n DESC"),
    ("order", "SELECT id, -id AS k FROM emp ORDER BY 2"),
    ("order", "SELECT id FROM emp ORDER BY FIELD(id, 3, 1) DESC, id"),
    ("order", "SELECT id FROM emp ORDER BY CASE WHEN boss IS NULL THEN 0 ELSE 1 END, name DESC"),
    ("order", "SELECT name FROM emp ORDER BY name COLLATE utf8mb4_bin DESC"),
    ("order", "SELECT name FROM dept ORDER BY (SELECT COUNT(*) FROM emp WHERE dept_id = dept.id), name"),
    ("order", "SELECT id FROM emp ORDER BY 9", 1054),
    ("limit", "SELECT id FROM emp ORDER BY id LIMIT 2"),
    ("limit", "SELECT id FROM emp ORDER BY id LIMIT 1, 2"),
    ("limit", "SELECT id FROM emp ORDER BY id LIMIT 2 OFFSET 4"),
    ("limit", "SELECT id FROM emp ORDER BY id LIMIT 0"),
    ("limit", "SELECT id FROM emp ORDER BY id LIMIT 3, 18446744073709551615"),
    ("limit", ["SELECT SQL_CALC_FOUND_ROWS id FROM emp ORDER BY id LIMIT 2", "SELECT FOUND_ROWS()"]),
    # joins
    ("join", "SELECT e.id, d.name FROM emp e INNER JOIN dept d ON e.dept_id = d.id ORDER BY e.id"),
    ("join", "SELECT e.id, d.name FROM emp e LEFT JOIN dept d ON e.dept_id = d.id ORDER BY e.id"),
    ("join", "SELECT d.id, e.id FROM emp e RIGHT OUTER JOIN dept d ON e.dept_id = d.id ORDER BY 1, 2"),
    ("join", "SELECT d.id FROM dept d LEFT JOIN emp e ON e.dept_id = d.id WHERE e.id IS NULL"),
    ("join", "SELECT d.id, e.id FROM dept d LEFT JOIN emp e ON e.dept_id = d.id AND e.salary > 4500 ORDER BY 1, 2"),
    ("join", "SELECT d.id, e.id FROM dept d, emp e WHERE e.dept_id = d.id ORDER BY 2"),
    ("join", "SELECT COUNT(*) FROM dept CROSS JOIN emp"),
    ("join", "SELECT * FROM dept NATURAL JOIN emp"),
    ("join", "SELECT * FROM dept JOIN pa USING (id) ORDER BY id"),
    ("join", "SELECT id, budget, c_id FROM dept LEFT JOIN ch USING (id) ORDER BY id"),
    ("join", "SELECT e.name, b.name FROM emp e LEFT JOIN emp b ON b.id = e.boss ORDER BY e.id"),
    ("join", "SELECT a.id, b.id FROM emp a JOIN emp b ON a.salary = b.salary AND a.id < b.id"),
    ("join", "SELECT a.id, b.id FROM pa a JOIN pa b ON a.id < b.id ORDER BY 1, 2"),
    ("join", "SELECT d.id, e.id, l.b FROM dept d LEFT JOIN (emp e JOIN lg l ON l.a = e.id) ON e.dept_id = d.id ORDER BY 1, 2, 3"),
    ("join", "SELECT d.id FROM dept d STRAIGHT_JOIN emp e ON e.dept_id = d.id ORDER BY e.id"),
    ("join", "SELECT id FROM emp FORCE INDEX (dept_id) WHERE dept_id = 1 ORDER BY id"),
    ("join", "SELECT d.id, e.id FROM { OJ dept d LEFT OUTER JOIN emp e ON e.dept_id = d.id } ORDER BY 1, 2"),
    # grouping
    ("group", "SELECT dept_id, COUNT(*), COUNT(salary), SUM(salary), AVG(salary), MIN(name), MAX(hired) FROM emp GROUP BY dept_id ORDER BY dept_id"),
    ("group", "SELECT dept_id, COUNT(*) c FROM emp GROUP BY dept_id HAVING c > 1 ORDER BY dept_id"),
    ("group", "SELECT dept_id FROM emp GROUP BY dept_id HAVING SUM(salary) > 4000 AND dept_id IS NOT NULL ORDER BY 1"),
    ("group", "SELECT YEAR(hired) y, COUNT(*) FROM emp GROUP BY y ORDER BY y"),
    ("group", "SELECT dept_id, boss, COUNT(*) FROM emp GROUP BY 1, 2 ORDER BY 1, 2"),
    ("group", "SELECT d.name, COUNT(e.id) FROM dept d LEFT JOIN emp e ON e.dept_id = d.id GROUP BY d.id ORDER BY d.id"),
    ("group", "SELECT dept_id, boss, SUM(salary) FROM emp GROUP BY dept_id, boss WITH ROLLUP"),
    ("group", "SELECT GROUP_CONCAT(DISTINCT dept_id ORDER BY dept_id DESC SEPARATOR '|') FROM emp"),
    ("group", "SELECT COUNT(DISTINCT a, b), COUNT(DISTINCT a), SUM(DISTINCT a) FROM lg"),
    ("group", "SELECT SUM(salary > 4000), SUM(IF(dept_id = 1, salary, 0)) FROM emp"),
    ("group", "SELECT JSON_ARRAYAGG(id), ANY_VALUE(1) FROM pa WHERE id = 1"),
    ("group", "SELECT COUNT(*) FROM emp HAVING COUNT(*) > 99"),
    ("group", "SELECT id FROM emp HAVING id > 3 ORDER BY id"),
    ("group", "SELECT dept_id, name FROM emp GROUP BY dept_id", 1055),
    ("group", "SELECT dept_id, COUNT(*) FROM emp", 1140),
    # subqueries
    ("subquery", "SELECT name, (SELECT COUNT(*) FROM emp WHERE dept_id = d.id) FROM dept d ORDER BY id"),
    ("subquery", "SELECT id FROM emp WHERE salary = (SELECT MAX(salary) FROM emp)"),
    ("subquery", "SELECT id FROM emp e WHERE salary >= (SELECT AVG(salary) FROM emp WHERE dept_id = e.dept_id) ORDER BY id"),
    ("subquery", "SELECT id FROM dept WHERE id IN (SELECT dept_id FROM emp) ORDER BY id"),
    ("subquery", "SELECT id FROM dept WHERE id NOT IN (SELECT dept_id FROM emp)"),
    ("subquery", "SELECT id FROM dept WHERE id NOT IN (SELECT dept_id FROM emp WHERE dept_id IS NOT NULL)"),
    ("subquery", "SELECT id FROM dept d WHERE EXISTS (SELECT 1 FROM emp WHERE dept_id = d.id) ORDER BY id"),
    ("subquery", "SELECT id FROM dept d WHERE NOT EXISTS (SELECT * FROM emp WHERE dept_id = d.id)"),
    ("subquery", "SELECT id FROM emp WHERE salary > ANY (SELECT salary FROM emp WHERE dept_id = 2) ORDER BY id"),
    ("subquery", "SELECT id FROM emp WHERE salary >= ALL (SELECT salary FROM emp WHERE salary IS NOT NULL)"),
    ("subquery", "SELECT id FROM emp WHERE id = SOME (SELECT boss FROM emp) ORDER BY id"),
    ("subquery", "SELECT id FROM emp WHERE (dept_id, salary) = (SELECT dept_id, MAX(salary) FROM emp WHERE dept_id = 1)"),
    ("subquery", "SELECT id FROM pa WHERE id IN (TABLE pa) ORDER BY id"),
    ("subquery", "SELECT x.d, x.c FROM (SELECT dept_id d, COUNT(*) c FROM emp GROUP BY dept_id) x WHERE x.c > 1 ORDER BY x.d"),
    ("subquery", "SELECT p, q FROM (SELECT id, name FROM dept) AS x (p, q) ORDER BY p"),
    ("subquery", "SELECT d.id, x.m FROM dept d, LATERAL (SELECT MAX(salary) m FROM emp WHERE dept_id = d.id) x ORDER BY d.id"),
    ("subquery", "SELECT d.id, x.id FROM dept d LEFT JOIN LATERAL (SELECT id FROM emp WHERE dept_id = d.id ORDER BY id LIMIT 1) x ON TRUE ORDER BY d.id"),
    ("subquery", "SELECT d.id, x.id, x.salary FROM dept d JOIN LATERAL (SELECT id, salary FROM emp WHERE dept_id = d.id ORDER BY salary DESC, id LIMIT 2) x ON x.salary > 1000 ORDER BY 1, 2"),
    ("subquery", "SELECT d.id, x.c, y.t FROM dept d, LATERAL (SELECT COUNT(*) FROM emp WHERE dept_id = d.id) x (c), LATERAL (SELECT x.c * 10 + d.id t) y ORDER BY d.id"),
    ("subquery", "SELECT d.name, x.v FROM dept d, LATERAL (SELECT d.id v UNION ALL SELECT id FROM emp WHERE dept_id = d.id) x ORDER BY d.id, x.v"),
    ("subquery", "SELECT d.id, x.m FROM dept d, (SELECT MAX(salary) m FROM emp WHERE dept_id = d.id) x", 1054),
    ("subquery", "SELECT d.id, x.m FROM dept d RIGHT JOIN LATERAL (SELECT MAX(salary) m FROM emp WHERE dept_id = d.id) x ON TRUE", 1054),
    ("subquery", "SELECT SUM(CASE WHEN EXISTS (SELECT 1 FROM emp WHERE dept_id = d.id) THEN 1 ELSE 0 END) FROM dept d"),
    ("subquery", "SELECT budget > 100 b, SUM((SELECT MAX(salary) FROM emp WHERE dept_id = d.id)) FROM dept d GROUP BY b ORDER BY b"),
    ("subquery", "SELECT b.id, SUM((SELECT COUNT(*) FROM emp WHERE boss = e.id)) FROM emp e JOIN emp b ON b.id = e.boss GROUP BY b.id ORDER BY b.id"),
    ("subquery", "SELECT d.id, SUM((SELECT COUNT(*) FROM emp WHERE boss = x.id)) n FROM dept d, LATERAL (SELECT id FROM emp WHERE dept_id = d.id) x GROUP BY d.id ORDER BY d.id"),
    ("subquery", "SELECT d.id, x.n FROM dept d, LATERAL (SELECT SUM((SELECT COUNT(*) FROM emp b WHERE b.boss = e.id)) n FROM emp e WHERE e.dept_id = d.id) x ORDER BY d.id"),
    ("subquery", "SELECT d.id, x.id FROM dept d, LATERAL (SELECT id FROM emp EXCEPT ALL SELECT d.id) x ORDER BY 1, 2"),
    ("subquery", "SELECT (SELECT id FROM emp)", 1242),
    ("subquery", "SELECT id FROM emp WHERE id = (SELECT 1, 2)", 1241),
    ("subquery", "SELECT * FROM (SELECT 1)", 1248),
    # common table expressions
    ("cte", "WITH x AS (SELECT dept_id, COUNT(*) c FROM emp GROUP BY dept_id) SELECT d.name, x.c FROM dept d JOIN x ON x.dept_id = d.id ORDER BY d.id"),
    ("cte", "WITH a AS (SELECT 1 v), b (w) AS (SELECT v + 1 FROM a) SELECT v, w FROM a, b"),
    ("cte", "WITH x AS (SELECT id FROM pa) SELECT a.id, b.id FROM x a JOIN x b ON b.id = a.id + 1 ORDER BY 1"),
    ("cte", "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5) SELECT i FROM n ORDER BY i"),
    ("cte", "WITH RECURSIVE t AS (SELECT id, name, 0 lvl FROM emp WHERE boss IS NULL UNION ALL SELECT e.id, e.name, lvl + 1 FROM emp e JOIN t ON e.boss = t.id) SELECT * FROM t ORDER BY id"),
    ("cte", "WITH RECURSIVE n AS (SELECT 1 i UNION SELECT (i % 3) + 1 FROM n) SELECT i FROM n ORDER BY i"),
    ("cte", "WITH RECURSIVE n AS (SELECT 1 i UNION ALL SELECT i + 1 FROM n) SELECT COUNT(*) FROM n", 3636),
    # set operations
    ("set", "SELECT dept_id FROM emp UNION SELECT id FROM dept ORDER BY 1"),
    ("set", "SELECT 1 UNION ALL SELECT 1 UNION ALL SELECT 2 ORDER BY 1"),
    ("set", "SELECT 1 UNION ALL SELECT 1 UNION DISTINCT SELECT 2 ORDER BY 1"),
    ("set", "SELECT a FROM lg INTERSECT SELECT id FROM pa ORDER BY 1"),
    ("set", "SELECT a FROM lg INTERSECT ALL SELECT a FROM lg WHERE b = 'x' ORDER BY 1"),
    ("set", "SELECT id FROM pa EXCEPT SELECT a FROM lg ORDER BY 1"),
    ("set", "SELECT a FROM lg EXCEPT ALL SELECT 1 ORDER BY 1"),
    ("set", "SELECT a FROM lg INTERSECT ALL SELECT 1 ORDER BY 1"),
    ("set", "SELECT 1 UNION SELECT 2 INTERSECT SELECT 2 ORDER BY 1"),
    ("set", "(SELECT id FROM emp ORDER BY id DESC LIMIT 1) UNION ALL (SELECT id FROM pa ORDER BY id LIMIT 1) ORDER BY 1"),
    ("set", "(SELECT id FROM pa ORDER BY id LIMIT 2) ORDER BY id DESC LIMIT 1"),
    ("set", "SELECT 1 a UNION SELECT 'x' ORDER BY a"),
    ("set", "SELECT 1, 2 UNION SELECT 1", 1222),
    ("set", "TABLE dept ORDER BY id DESC LIMIT 2"),
    ("set", "TABLE pa UNION SELECT 9 ORDER BY id"),
    ("set", "VALUES ROW(1, 'a'), ROW(2, 'b')"),
    ("set", "SELECT column_0 + 1, x.column_1 FROM (VALUES ROW(1, 'a'), ROW(2, 'b')) x ORDER BY 1"),
    # window functions
    ("window", "SELECT id, RANK() OVER w, DENSE_RANK() OVER w, ROW_NUMBER() OVER (ORDER BY salary DESC, id) FROM emp WINDOW w AS (ORDER BY salary DESC) ORDER BY id"),
    ("window", "SELECT id, SUM(salary) OVER (PARTITION BY dept_id ORDER BY id) FROM emp ORDER BY id"),
    ("window", "SELECT id, LAG(name) OVER (ORDER BY id), LEAD(name, 2, '-') OVER (ORDER BY id) FROM emp ORDER BY id"),
    ("window", "SELECT id, SUM(id) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM emp ORDER BY id"),
    ("window", "SELECT id, COUNT(*) OVER (ORDER BY hired RANGE BETWEEN INTERVAL 1 YEAR PRECEDING AND CURRENT ROW) FROM emp ORDER BY id"),
    ("window", "SELECT id, FIRST_VALUE(name) OVER w, LAST_VALUE(name) OVER w, NTH_VALUE(name, 2) OVER w FROM emp WINDOW w AS (PARTITION BY dept_id ORDER BY id) ORDER BY id"),
    ("window", "SELECT id, NTILE(2) OVER w, PERCENT_RANK() OVER w, CUME_DIST() OVER w FROM emp WINDOW w AS (ORDER BY id) ORDER BY id"),
    ("window", "SELECT dept_id, SUM(COUNT(*)) OVER (ORDER BY dept_id) FROM emp GROUP BY dept_id ORDER BY dept_id"),
    ("window", "SELECT id FROM emp WHERE ROW_NUMBER() OVER () = 1", 3593),
    # JSON_TABLE
    ("jsontable", "SELECT * FROM JSON_TABLE('[{\"a\":1},{\"a\":null},{}]', '$[*]' COLUMNS (n FOR ORDINALITY, a INT PATH '$.a' DEFAULT '9' ON EMPTY)) j ORDER BY n"),
    ("jsontable", "SELECT ty.id, j.v FROM ty, JSON_TABLE(ty.js, '$.l[*]' COLUMNS (v INT PATH '$')) j ORDER BY 1, 2"),
    # locking reads, INTO
    ("locking", "SELECT id FROM pa WHERE id = 1 FOR UPDATE"),
    ("locking", "SELECT id FROM pa ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED"),
    ("locking", "SELECT p.id FROM pa p JOIN dept d ON d.id = p.id WHERE p.id = 1 FOR SHARE OF p NOWAIT"),
    ("locking", "SELECT id FROM pa WHERE id = 1 LOCK IN SHARE MODE"),
    ("into", ["SELECT id, name INTO @a, @b FROM dept WHERE id = 2", "SELECT @a, @b"]),
    ("into", ["SET @a = 5", "SELECT id INTO @a FROM dept WHERE id = 99", "SELECT @a"]),
    ("into", "SELECT id INTO @a FROM dept", 1172),
    ("into", "SELECT id INTO @a, @b FROM dept WHERE id = 1", 1222),
    ("prepared", ["PREPARE q FROM 'SELECT id FROM emp WHERE dept_id = ? ORDER BY id LIMIT ?'", "SET @d = 1, @n = 1", "EXECUTE q USING @d, @n"]),
]

# ---- INSERT, REPLACE, UPDATE, DELETE ---------------------------------------

# (category, sql or list of sql, tables to compare afterwards
#  [, expected MySQL error of the last statement])
WRITE_CASES = [
    # INSERT
    ("insert", "INSERT INTO dept VALUES (4,'New',1)", "dept"),
    ("insert", "INSERT dept (name, id) VALUES ('New', 4)", "dept"),
    ("insert", "INSERT INTO dept (id) VALUE (4), (5)", "dept"),
    ("insert", "INSERT INTO dept VALUES ROW(4,'a',1), ROW(5,'b',2)", "dept"),
    ("insert", "INSERT INTO dept (id, name, budget) VALUES (4, UPPER('abc'), 2 * 3), (5, DEFAULT, NULL)", "dept"),
    ("insert", "INSERT INTO dept (id, budget) VALUES (4, id + 10)", "dept"),
    ("insert", "INSERT INTO dept SET id = 4, name = 'Set'", "dept"),
    ("insert", "INSERT INTO ty () VALUES ()", "ty"),
    ("insert", "INSERT INTO ty (vc, nn, gen) VALUES ('g', 4, DEFAULT)", "ty"),
    ("insert", "INSERT INTO ty (vc, nn) VALUES ('d', DEFAULT), ('e', DEFAULT(nn) + 1)", "ty"),
    ("insert", "INSERT INTO ty (en, st, js, dt) VALUES (2, 'z,x,x', '{\"b\":1,\"a\":2}', '2024-5-6 7:8:9')", "ty"),
    ("insert", "INSERT HIGH_PRIORITY INTO dept (id) VALUES (4)", "dept"),
    ("insert", "INSERT LOW_PRIORITY INTO dept (id) VALUES (4)", "dept"),
    ("insert", "INSERT INTO dept (id, budget) VALUES (4, (SELECT COUNT(*) FROM emp))", "dept"),
    # AUTO_INCREMENT and LAST_INSERT_ID()
    ("autoinc", ["INSERT INTO emp (name) VALUES ('F'), ('G')", "SELECT LAST_INSERT_ID(), ROW_COUNT()"], "emp"),
    ("autoinc", ["INSERT INTO emp (id, name) VALUES (0, 'F'), (NULL, 'G')", "SELECT LAST_INSERT_ID()"], "emp"),
    ("autoinc", ["INSERT INTO emp (id, name) VALUES (20, 'F')", "INSERT INTO emp (name) VALUES ('G')"], "emp"),
    ("autoinc", ["DELETE FROM emp WHERE id = 5", "INSERT INTO emp (name) VALUES ('F')"], "emp"),
    ("autoinc", ["DELETE FROM emp", "INSERT INTO emp (name) VALUES ('F')"], "emp"),
    ("autoinc", ["TRUNCATE TABLE emp", "INSERT INTO emp (name) VALUES ('F')"], "emp"),
    # INSERT ... SELECT
    ("insert-select", "INSERT INTO lg SELECT id, name FROM dept", "lg"),
    ("insert-select", "INSERT INTO lg (a) SELECT a + 1 FROM lg", "lg"),
    ("insert-select", "INSERT INTO pa SELECT id + 10 FROM pa WHERE id > 1", "pa"),
    ("insert-select", "INSERT INTO dept (id, name) SELECT dept_id + 10, GROUP_CONCAT(name ORDER BY id) FROM emp WHERE dept_id IS NOT NULL GROUP BY dept_id", "dept"),
    ("insert-select", "INSERT INTO lg (a) SELECT 7 UNION ALL SELECT 8", "lg"),
    ("insert-select", "INSERT INTO lg (a) WITH x AS (SELECT 9 v) SELECT v FROM x", "lg"),
    ("insert-select", "INSERT INTO pa SELECT * FROM (VALUES ROW(8), ROW(9)) v", "pa"),
    ("insert-select", ["CREATE TEMPORARY TABLE tmp (id INT)", "INSERT INTO tmp TABLE pa", "SELECT * FROM tmp ORDER BY id"], ""),
    # ON DUPLICATE KEY UPDATE
    ("odku", "INSERT INTO dept VALUES (1,'X',5) ON DUPLICATE KEY UPDATE budget = budget + VALUES(budget), name = 'dup'", "dept"),
    ("odku", "INSERT INTO dept VALUES (1,'X',5), (9,'N',9) AS new ON DUPLICATE KEY UPDATE budget = dept.budget + new.budget", "dept"),
    ("odku", "INSERT INTO dept VALUES (1,'X',5) AS new (i, n, b) ON DUPLICATE KEY UPDATE name = CONCAT(dept.name, n), budget = b", "dept"),
    ("odku", "INSERT INTO emp (name, salary) VALUES ('Ann', 1) ON DUPLICATE KEY UPDATE salary = salary + 1", "emp"),
    ("odku", ["INSERT INTO emp (name) VALUES ('Bob') ON DUPLICATE KEY UPDATE id = LAST_INSERT_ID(id), dept_id = 2", "SELECT LAST_INSERT_ID()"], "emp"),
    ("odku", "INSERT INTO dept (id, budget) SELECT dept_id, COUNT(*) FROM emp WHERE dept_id > 0 GROUP BY dept_id ON DUPLICATE KEY UPDATE budget = VALUES(budget)", "dept"),
    ("odku", "INSERT INTO ty (id, nn) VALUES (1, 5) ON DUPLICATE KEY UPDATE nn = DEFAULT, un = DEFAULT(nn) + 1", "ty"),
    ("odku", "INSERT INTO dept SET id = 1, budget = 1 ON DUPLICATE KEY UPDATE budget = NULL", "dept"),
    # INSERT IGNORE
    ("ignore", ["INSERT IGNORE INTO dept VALUES (1,'X',5), (4,'N',9)", "SHOW WARNINGS"], "dept"),
    ("ignore", ["INSERT IGNORE INTO ty (ti, un, vc, en) VALUES (999, -1, 'too long', 'q')", "SHOW WARNINGS"], "ty"),
    ("ignore", ["INSERT IGNORE INTO ty (nn) VALUES (NULL), (-1)", "SHOW WARNINGS"], "ty"),
    ("ignore", ["INSERT IGNORE INTO ch VALUES (4, 99, NULL, NULL), (5, 1, NULL, NULL)", "SHOW COUNT(*) WARNINGS"], "ch"),
    # rejected INSERTs: the error, and nothing written
    ("insert-error", "INSERT INTO dept VALUES (4,'ok',1), (1,'dup',1)", "dept", 1062),
    ("insert-error", "INSERT INTO emp (name) VALUES ('ANN')", "emp", 1062),
    ("insert-error", "INSERT INTO dept VALUES (4,'x')", "dept", 1136),
    ("insert-error", "INSERT INTO dept (id, id) VALUES (4, 5)", "dept", 1110),
    ("insert-error", "INSERT INTO dept (nosuch) VALUES (4)", "dept", 1054),
    ("insert-error", "INSERT INTO emp (salary) VALUES (1)", "emp", 1364),
    ("insert-error", "INSERT INTO emp (name) VALUES (NULL)", "emp", 1048),
    ("insert-error", "INSERT INTO ty (ti) VALUES (128)", "ty", 1264),
    ("insert-error", "INSERT INTO ty (un) VALUES (-1)", "ty", 1264),
    ("insert-error", "INSERT INTO ty (vc) VALUES ('123456')", "ty", 1406),
    ("insert-error", "INSERT INTO ty (en) VALUES ('q')", "ty", 1265),
    ("insert-error", "INSERT INTO ty (js) VALUES ('{')", "ty", 3140),
    ("insert-error", "INSERT INTO ty (dt) VALUES ('2024-02-30')", "ty", 1292),
    ("insert-error", "INSERT INTO ty (ti) VALUES ('abc')", "ty", 1366),
    ("insert-error", "INSERT INTO ty (nn) VALUES (-1)", "ty", 3819),
    ("insert-error", "INSERT INTO ty (gen) VALUES (1)", "ty", 3105),
    ("insert-error", "INSERT INTO ch VALUES (4, 99, NULL, NULL)", "ch", 1452),
    # REPLACE
    ("replace", "REPLACE INTO dept VALUES (1,'R',1), (7,'S',2)", "dept"),
    ("replace", "REPLACE dept SET id = 1, name = 'R'", "dept"),
    ("replace", "REPLACE INTO dept (id, name) SELECT id, name FROM emp", "dept"),
    ("replace", "REPLACE INTO emp (id, name) VALUES (1, 'Bob')", "emp"),
    ("replace", "REPLACE INTO pa VALUES (1)", "pa ch"),
    # UPDATE
    ("update", "UPDATE dept SET budget = 1", "dept"),
    ("update", "UPDATE dept SET budget = budget * 2, name = CONCAT(name, budget) WHERE id < 3", "dept"),
    ("update", "UPDATE dept AS d SET d.name = 'x' WHERE d.id = 1", "dept"),
    ("update", "UPDATE emp SET salary = salary * 1.1 WHERE hired < '2021-12-31'", "emp"),
    ("update", "UPDATE emp SET salary = DEFAULT, hired = NULL WHERE id = 1", "emp"),
    ("update", "UPDATE ty SET nn = DEFAULT WHERE id = 1", "ty"),
    ("update", "UPDATE ty SET gen = DEFAULT, nn = 5 WHERE id = 1", "ty"),
    ("update", "UPDATE ty SET un = DEFAULT(nn) * 2, vc = DEFAULT WHERE id = 1", "ty"),
    ("update", "UPDATE emp SET dept_id = 9 ORDER BY salary DESC, id LIMIT 2", "emp"),
    ("update", "UPDATE dept SET id = id + 1 ORDER BY id DESC", "dept"),
    ("update", "UPDATE lg SET b = 'w' WHERE a = 1", "lg"),
    ("update", "UPDATE lg SET a = 0 LIMIT 0", "lg"),
    ("update", "UPDATE ty SET js = JSON_SET(js, '$.k', 'new', '$.m', TRUE) WHERE id < 3", "ty"),
    ("update", "UPDATE ty SET st = CONCAT_WS(',', st, 'y'), en = en + 1 WHERE id = 1", "ty"),
    ("update", "UPDATE emp SET salary = (SELECT MAX(budget) FROM dept) WHERE id = 1", "emp"),
    ("update", "UPDATE dept d SET budget = (SELECT SUM(salary) FROM emp WHERE dept_id = d.id)", "dept"),
    ("update", "UPDATE dept SET budget = 0 WHERE id NOT IN (SELECT dept_id FROM emp WHERE dept_id IS NOT NULL)", "dept"),
    ("update", "UPDATE emp SET salary = 1 WHERE id IN (SELECT * FROM (SELECT boss FROM emp) x)", "emp"),
    ("update", "UPDATE emp SET salary = CASE id WHEN 1 THEN 10 WHEN 2 THEN 20 ELSE salary END", "emp"),
    ("update", "WITH x AS (SELECT 2 i) UPDATE dept SET budget = 0 WHERE id IN (SELECT i FROM x)", "dept"),
    ("update", ["SET @n = 0", "UPDATE dept SET budget = (@n := @n + 1) ORDER BY id", "SELECT @n"], "dept"),
    ("update", "UPDATE LOW_PRIORITY dept SET budget = 1 WHERE id = 1", "dept"),
    ("update", ["UPDATE IGNORE dept SET id = 2 WHERE id = 1", "SHOW WARNINGS"], "dept"),
    ("update", ["UPDATE IGNORE ty SET ti = 999, vc = 'too long' WHERE id = 1", "SHOW WARNINGS"], "ty"),
    # multi-table UPDATE
    ("update-join", "UPDATE emp e JOIN dept d ON d.id = e.dept_id SET e.salary = d.budget, d.budget = 0 WHERE e.id IN (1, 3)", "emp dept"),
    ("update-join", "UPDATE emp, dept SET emp.salary = 1 WHERE emp.dept_id = dept.id AND dept.name = 'Dev'", "emp dept"),
    ("update-join", "UPDATE dept d LEFT JOIN emp e ON e.dept_id = d.id SET d.name = 'none' WHERE e.id IS NULL", "dept"),
    ("update-join", "UPDATE dept d JOIN (SELECT dept_id, COUNT(*) c FROM emp GROUP BY dept_id) x ON x.dept_id = d.id SET d.budget = x.c", "dept"),
    ("update-join", "UPDATE emp e JOIN emp b ON b.id = e.boss SET e.dept_id = 7 WHERE b.name = 'Cid'", "emp"),
    # rejected UPDATEs
    ("update-error", "UPDATE dept SET id = 1", "dept", 1062),
    ("update-error", "UPDATE emp SET name = NULL", "emp", 1048),
    ("update-error", "UPDATE ty SET nn = nn - 2", "ty", 3819),
    ("update-error", "UPDATE ty SET gen = 1", "ty", 3105),
    ("update-error", "UPDATE emp SET name = DEFAULT", "emp", 1364),
    ("update-error", "UPDATE dept SET nosuch = 1", "dept", 1054),
    ("update-error", "UPDATE emp SET salary = 1 WHERE id IN (SELECT boss FROM emp)", "emp", 1093),
    ("update-error", "UPDATE emp e JOIN dept d ON d.id = e.dept_id SET e.salary = 1 LIMIT 1", "emp", 1221),
    ("update-error", "UPDATE ch SET c_id = 99 WHERE id = 1", "ch", 1452),
    # DELETE
    ("delete", "DELETE FROM lg", "lg"),
    ("delete", "DELETE FROM lg WHERE a = 1 LIMIT 1", "lg"),
    ("delete", "DELETE FROM lg WHERE b IS NULL OR a IS NULL", "lg"),
    ("delete", "DELETE FROM emp ORDER BY salary DESC, id LIMIT 2", "emp"),
    ("delete", "DELETE FROM emp AS e WHERE e.id = 1", "emp"),
    ("delete", "DELETE FROM dept WHERE id NOT IN (SELECT dept_id FROM emp WHERE dept_id IS NOT NULL)", "dept"),
    ("delete", "DELETE FROM dept WHERE EXISTS (SELECT 1 FROM emp WHERE emp.dept_id = dept.id)", "dept"),
    ("delete", "DELETE FROM emp WHERE id IN (SELECT * FROM (SELECT MIN(id) FROM emp GROUP BY dept_id) x)", "emp"),
    ("delete", "WITH x AS (SELECT 2 i) DELETE FROM dept WHERE id IN (SELECT i FROM x)", "dept"),
    ("delete", "DELETE LOW_PRIORITY FROM dept WHERE id = 1", "dept"),
    ("delete", "DELETE QUICK FROM dept WHERE id = 1", "dept"),
    ("delete", ["DELETE IGNORE FROM pa WHERE id > 1", "SHOW WARNINGS"], "pa ch"),
    ("delete", ["DELETE IGNORE pa FROM pa JOIN dept ON dept.id = pa.id", "SHOW WARNINGS"], "pa ch"),
    # multi-table DELETE
    ("delete-join", "DELETE e FROM emp e JOIN dept d ON d.id = e.dept_id WHERE d.name = 'Dev'", "emp dept"),
    ("delete-join", "DELETE emp, dept FROM emp JOIN dept ON dept.id = emp.dept_id WHERE dept.id = 1", "emp dept"),
    ("delete-join", "DELETE FROM e, d USING emp e JOIN dept d ON d.id = e.dept_id WHERE d.id = 1", "emp dept"),
    ("delete-join", "DELETE d FROM dept d LEFT JOIN emp e ON e.dept_id = d.id WHERE e.id IS NULL", "emp dept"),
    ("delete-join", "DELETE a FROM emp a JOIN emp b ON a.salary = b.salary AND a.id > b.id", "emp"),
    # foreign keys
    ("fk", "DELETE FROM pa WHERE id = 1", "pa ch"),
    ("fk", "DELETE FROM pa WHERE id = 3", "pa ch", 1451),
    ("fk", "UPDATE pa SET id = 10 WHERE id = 1", "pa ch"),
    ("fk", "UPDATE pa SET id = 30 WHERE id = 3", "pa ch", 1451),
    ("fk", ["SET foreign_key_checks = 0", "DELETE FROM pa WHERE id = 3"], "pa ch"),
    ("delete-error", "DELETE FROM emp WHERE id IN (SELECT boss FROM emp)", "emp", 1093),
    ("delete-error", "DELETE FROM dept WHERE nosuch = 1", "dept", 1054),
    # through a view
    ("view", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150", "INSERT INTO vw VALUES (4, 'New', 1), (5, 'Big', 900)", "REPLACE INTO vw (k, b) VALUES (4, 7)", "SELECT * FROM vw ORDER BY k"], "dept"),
    ("view", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150", "INSERT INTO vw (k, b) VALUES (1, 2) ON DUPLICATE KEY UPDATE b = vw.b + VALUES(b), title = 'dup'"], "dept"),
    ("view", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150", "UPDATE vw AS x SET x.title = CONCAT(x.title, x.k), b = b + 1"], "dept"),
    ("view", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150", "UPDATE vw SET b = (SELECT COUNT(*) FROM emp WHERE emp.dept_id = k)"], "dept emp"),
    ("view", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150", "INSERT INTO vw SELECT id + 10, name, 5 FROM emp", "DELETE FROM vw WHERE k > 2 ORDER BY k DESC LIMIT 2"], "dept"),
    ("view", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150", "DELETE FROM vw"], "dept"),
    ("view", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150 WITH CHECK OPTION", "UPDATE vw SET b = b + 100"], "dept", 1369),
    ("view", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150 WITH CHECK OPTION", "INSERT IGNORE INTO vw VALUES (4, 'a', 1), (5, 'b', 150)", "SHOW WARNINGS"], "dept"),
    ("view", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150", "ALTER VIEW vw AS SELECT id, budget FROM dept", "UPDATE vw SET budget = 3 WHERE id = 3"], "dept"),
    ("view-error", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150", "UPDATE vw SET budget = 1"], "dept", 1054),
    ("view-error", ["CREATE OR REPLACE VIEW vw (k, title, b) AS SELECT id, name, budget FROM dept WHERE budget < 150", "REPLACE INTO vw VALUES (2, 'x', 1)"], "dept", 3059),
    ("view-error", ["CREATE OR REPLACE VIEW vw AS SELECT MAX(id) m FROM dept", "DELETE FROM vw"], "dept", 1288),
    # outside strict mode values are adjusted, with a warning
    ("non-strict", ["SET sql_mode = ''", "INSERT INTO ty (ti, un, vc, en) VALUES (999, -1, 'too long', 'q')", "SHOW WARNINGS"], "ty"),
    ("non-strict", ["SET sql_mode = ''", "INSERT INTO ty (dt) VALUES ('bad')", "SHOW WARNINGS"], "ty"),
    ("non-strict", ["SET sql_mode = ''", "INSERT INTO emp (salary) VALUES ('12abc')", "SHOW WARNINGS"], "emp"),
    ("non-strict", ["SET sql_mode = ''", "UPDATE ty SET nn = NULL WHERE id = 1", "SHOW WARNINGS"], "ty"),
    ("non-strict", ["SET sql_mode = 'NO_AUTO_VALUE_ON_ZERO'", "INSERT INTO emp (id, name) VALUES (0, 'Zed')"], "emp"),
    # transactions around writes
    ("trx", ["BEGIN", "DELETE FROM emp", "COMMIT AND CHAIN", "INSERT INTO dept (id) VALUES (4)", "ROLLBACK"], "emp dept"),
    ("delete", "DELETE FROM emp WHERE id = 1 || id = 5", "emp"),
    ("update", "UPDATE dept SET budget = 0 WHERE id = 1 || id = 2", "dept"),
    ("trx", ["BEGIN", "DELETE FROM emp", "INSERT INTO dept (id) VALUES (4)", "ROLLBACK"], "emp dept"),
    ("trx", ["BEGIN", "UPDATE dept SET budget = 1", "SAVEPOINT s", "DELETE FROM dept", "ROLLBACK TO s", "COMMIT"], "dept"),
    ("trx", ["BEGIN", "INSERT INTO pa VALUES (4)", "SELECT COUNT(*) FROM pa", "UPDATE pa SET id = 5 WHERE id = 4", "COMMIT"], "pa"),
    ("trx", ["PREPARE q FROM 'UPDATE dept SET budget = ? WHERE id = ?'", "SET @b = 5, @i = 1", "EXECUTE q USING @b, @i"], "dept"),
]

# ---- known gaps ------------------------------------------------------------

# Statements that do not behave as on MySQL 8.4 yet, by their text (the
# statements of a list joined with "; "), with what differs. They are reported
# and do not fail the run. One that starts to match does: remove it here then,
# so that the list stays true and the case guards the fix.
KNOWN_GAPS = {}

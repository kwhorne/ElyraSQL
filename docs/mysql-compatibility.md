# MySQL Compatibility

ElyraSQL speaks the MySQL wire protocol, so standard MySQL clients, GUIs, and
drivers connect without modification.

## What works

- **Text protocol** (`COM_QUERY`) — the common path for most clients and CLIs.
- **Prepared statements** (`COM_STMT_PREPARE`/`EXECUTE`) — typed parameters
  (including `DATE`/`DATETIME`/`TIME` from the binary protocol), value escaping,
  statement reuse; used by many ORMs and drivers. A later execution that
  reuses the parameter types sent before (new-params-bound flag 0, as
  libmysqlclient, mysqlnd and Connector/J send it) reads its values as sent
  (since 1.13.28); one that never sent types is MySQL's 1210.
- **`COM_RESET_CONNECTION` and `COM_CHANGE_USER`** — a reset (what a
  connection pool sends before reusing a connection) starts the session
  afresh: the open transaction rolled back, user variables, `sql_mode`,
  `LAST_INSERT_ID`, prepared statements and table locks gone, the user and
  database kept. A change of user authenticates the new user as the
  handshake does and gives it a new session; a failed one ends the
  connection.
- **SQL-level prepared statements** — `PREPARE name FROM 'text' | @var`,
  `EXECUTE name [USING @a, ...]` and `{DEALLOCATE | DROP} PREPARE name`, with
  MySQL's errors (1243 unknown name, 1210 wrong argument count, 1295 for a
  nested PREPARE). As in MySQL, statements are per connection and do not
  commit a transaction, and a SELECT, INSERT, REPLACE, UPDATE or DELETE is
  parsed at PREPARE; another statement's syntax is checked when it runs.
  Both kinds of prepared statement are checked against the schema when they
  are prepared (since 1.13.38), as in MySQL and in its order: the
  account's privileges (1142, 1143), tables (1146, 1049), columns (1054,
  1052), functions (1305) and the number of values of an `INSERT` (1136),
  in `SELECT`, `INSERT`, `REPLACE`, `UPDATE`, `DELETE`, `EXPLAIN`, `CREATE
  TABLE ... SELECT` / `LIKE` and `CREATE VIEW`. Other DDL, `SHOW` and the
  like are prepared whatever they name, and fail when they run. Not checked
  until they run, where MySQL checks at PREPARE: `SET @v = (SELECT ...)`,
  `CALL`, an unknown `@@variable`, the document of a `JSON_TABLE`; and `LOCK
  TABLES`, `USE`, `LOAD DATA` and the `SAVEPOINT` statements can be prepared,
  where MySQL answers 1295. An
  account without privileges that names a table that does not exist gets
  1146, where MySQL answers 1142.
  A column that holds a parameter is named by its text, `?` in it: `SELECT
  ?` has a column `?`, whatever the value.
  A `?` is a parameter where MySQL's parser reads one: not in a string, a
  quoted name or a comment, but in a version comment that runs (since
  1.13.28, for both kinds of prepared statement).
- **Authentication** — `mysql_native_password` by **default** (widest driver
  compatibility), with `caching_sha2_password` available opt-in (see below).
- **TLS** — clients may negotiate SSL.
- **Affected rows** — as MySQL counts them: an UPDATE counts the rows it
  changed, or with `CLIENT_FOUND_ROWS` (Django, Rails' mysql2 and
  Connector/J connect with it) the rows it matched, and `ROW_COUNT()` follows.
  The OK packet carries MySQL's info text — `Rows matched: 2  Changed: 1
  Warnings: 0` after an UPDATE, `Records: 3  Duplicates: 0  Warnings: 0` after
  an INSERT of several rows or from a SELECT, a REPLACE or an ALTER TABLE —
  which the `mysql` client prints under "Query OK". The OK and EOF packets
  carry the statement's warning count (since 1.13.34; see
  [Warnings](#warnings)).
- **Handshake** — reports a MySQL-looking version, e.g. `8.0.12-ElyraSQL-1.14.1`,
  and answers the session/introspection queries clients send on connect
  (`SELECT @@version_comment`, `SELECT VERSION()`, `SET ...`,
  `SHOW VARIABLES/STATUS/COLLATION/DATABASES/TABLE STATUS`, and the
  `information_schema` tables GUI tools read to build their schema tree).

## SIGNAL and handlers

Since 1.13.38, measured against MySQL 8.4.3:

- **`CASE`**, simple and searched, as a statement. A `WHEN NULL` matches
  nothing, the operand is evaluated once, and without a true branch and an
  `ELSE` it is 1339 (`Case not found for CASE statement`, SQLSTATE 20000),
  which a handler can take.
- **`SIGNAL` and `RESIGNAL`** with an SQLSTATE or a condition declared for
  one, and every `SET` item of MySQL, in procedures and triggers and, for
  `SIGNAL`, outside them. The defaults are 1642 for a warning (class `01`),
  1643 for not found (`02`) and 1644 for any other; 1407 is a bad SQLSTATE,
  1645 a `RESIGNAL` outside a handler, 1646 a condition declared for an
  error code, 1319 an undefined condition, 1641 an item given twice, 1231
  and 1648 values an item does not take. Neither can be prepared (1295).
- **Handlers** are chosen as in MySQL: the innermost block that has one, in
  it an error code before an SQLSTATE before a class. A handler runs with
  the diagnostics area as the condition left it; `RESIGNAL` puts it back.
- **`GET [CURRENT|STACKED] DIAGNOSTICS`** reads the statement's `NUMBER` and
  `ROW_COUNT` and a condition's items into user variables, local variables
  and parameters. A condition number that is not there leaves error 1758 in
  the area and is no error of the statement; `STACKED` outside a handler is
  3004. The names of tables and columns are empty for the server's own
  errors, as MySQL has them.
- **Checked at `CREATE`**, as in MySQL: a body's syntax (1064 near the text
  MySQL names), a `SET` of a name that is neither declared nor a system
  variable (1193), and in a trigger `NEW` and `OLD` where there is no such
  row or column (1363, 1362, 1054), and a statement that returns rows
  (1415), ends the transaction (1422, 1445) or is prepared (1336).
  A statement of MySQL's that ElyraSQL does not know is taken, so that a dump
  loads, and fails when it runs. A `SET` of a plugin's variable (as
  `rpl_semi_sync_source_enabled`) is taken whether or not MySQL has the
  plugin.
- **A body may be a single statement**: `CREATE PROCEDURE p() SELECT 1`.
  `SHOW CREATE PROCEDURE` writes the characteristics as MySQL does, and
  `information_schema.ROUTINES` has the definition, data access, security
  type and comment.
- **A `CALL` that fails** has sent the result sets of the statements before,
  over both protocols; the error follows them.
- **A `SET` of a system variable in a body** sets the session's, which keeps
  it after the `CALL`, `sql_mode` excepted (it comes back). `SET GLOBAL` works
  there too.

## Types of local variables and parameters

Since 1.13.39, measured against MySQL 8.4.3: a local variable or
parameter of a procedure or trigger has its declared type, and what is
assigned to it is converted as MySQL converts it. Before, only dates and times
were converted, and a `CHAR(3)` kept any text.

- **Everywhere a value is assigned**: `DECLARE ... DEFAULT`, `SET`, `SELECT ...
  INTO`, `FETCH ... INTO`, `GET DIAGNOSTICS`, arguments of a `CALL` and what an
  `OUT` or `INOUT` parameter gives back to a local variable.
- **All types**: integers with their range and `UNSIGNED`, `DECIMAL(p,s)`
  rounded, `DOUBLE`, `CHAR`, `VARCHAR`, `TEXT` and the binary types with their
  length, `ENUM` and `SET`, `YEAR`, `BIT`, `JSON`, dates and times with their
  fractional digits.
- **Strict mode decides**: a value that does not fit is an error (1264, 1265,
  1292, 1366, 1406, 3140, 3156), which a handler can take, and the variable is
  NULL after it. Without strict mode it is cut or clipped with a warning.
  Digits a `DECIMAL` drops, and spaces a `VARCHAR` does, are a note in both.
  Assignments in a body follow the `sql_mode` the routine was made with; the
  arguments of a `CALL` follow the caller's and are converted before the body
  runs, so the routine's own handlers do not take their errors.
- **The error of a `DEFAULT`** is offered to the handlers of the outer blocks
  only, and to none when the block itself has a handler for it.
- **`GET DIAGNOSTICS`** into a variable that is too short cuts the text without
  a warning.
- **Checked at `CREATE`**: a type that is none is 1064, and lengths, precisions
  and members MySQL refuses have its errors (1074, 1115, 1291, 1425, 1426, 1427,
  1439, ...). A routine an earlier version stored is not checked again: a
  variable whose type is none keeps its values as they are.

Not as in MySQL:

- `FLOAT` has the precision of a `DOUBLE`, a `DECIMAL` at most 38 digits
  (as in columns), the value of a `ZEROFILL` variable is read without its
  zeros, and `latin1` and `ascii` variables
  hold utf8mb4.
- A `BIT` variable is sent as an integer. An `ENUM` or `SET` variable in
  arithmetic, or compared with a number, is its text (`v + 0`, `v = 2`); one
  assigned to a numeric variable is its number, as in MySQL. A `BINARY`
  variable cannot be used in arithmetic.
- `v - 2` on an `UNSIGNED` variable is negative where MySQL gives 1690.
- A spatial variable takes any value (MySQL: 1416), and `VECTOR` is a type.
- `FETCH` or `SELECT ... INTO` of a `CHAR` column, or `FETCH` of an expression
  over `TEXT` or `JSON`, into a shorter `VARCHAR` is 1265 where MySQL has 1406.
- Without strict mode, `'900:00:00'` assigned to a `DATE` or `DATETIME` is
  kept as that text, where MySQL reads the year 900.
- 3156 names the variable where MySQL names the function (`from column
  json_array`), and `SHOW WARNINGS` after a `CALL` has no warnings about
  arguments once the body has run a statement.

## Numeric columns

Since 1.13.40, measured against MySQL 8.4.3.

- **A value outside a `DECIMAL(p,s)` column's range is not stored.** In
  strict mode it is 1264 `Out of range value for column 'a' at row 1`; without
  it, or with `IGNORE`, the nearest value of the type is stored (`999.99` in a
  `DECIMAL(5,2)`) with warning 1264. Up to 1.13.39 `1234.5` was stored in a
  `DECIMAL(5,2)` as `1234.50`. The same holds for `FLOAT` (`1e39`) and for
  `FLOAT(m,d)` and `DOUBLE(m,d)`. Decimals that are rounded away are note 1265
  for a `DECIMAL`, and nothing for the others.
- **Wherever a value gets into a column**: `INSERT`, `REPLACE`, `UPDATE`,
  `ON DUPLICATE KEY UPDATE`, `LOAD DATA`, prepared statements, `SET NEW.col`
  (an error there with `IGNORE` too, as in MySQL), generated columns,
  `CREATE TABLE t (a DECIMAL(5,2)) SELECT ...`, and `ALTER TABLE` that gives a
  column another type. A literal `DEFAULT` out of range is 1067.
- **Values stored out of range by an earlier version** are read, compared and
  indexed as before. An `UPDATE` of other columns keeps them, as does one that
  assigns the value the row has. A new value has to fit. `ALTER TABLE ...
  MODIFY` keeps them when the type stays the same, and refuses (strict mode)
  or clips them when it changes. Changing only the `(m,d)` of a `FLOAT` or
  `DOUBLE` checks no values, as in MySQL. **A dump clips them when it is restored**,
  with a warning only: `mysqldump` files turn strict mode off. Find them with
  `SELECT * FROM t WHERE ABS(a) >= 1000` for a `DECIMAL(5,2)`, and give the
  column a type that holds them.
- **A date or time in a numeric column is its number**, since 1.13.46:
  `20200102`, `20200102030405`, `-10203`, with the fraction rounded or kept as
  the column's type has it, and 1264 out of its range. It was 1366. This holds
  for literals, `CAST`, functions and columns, in `INSERT`, `UPDATE`, `REPLACE`,
  `ON DUPLICATE KEY UPDATE`, `SET NEW.col`, variables and defaults. As in
  MySQL, a `DATE` *column* copied to a `BIGINT`, `DECIMAL` or `DOUBLE` column
  gets a time of zeros (`20200102000000`) where `DATE '2020-01-02'` does not,
  and a value that MySQL passes on as text -- of a user variable, `IF`,
  `COALESCE` or a subquery -- is read as text.
- **Text that is not a number** is 1265 `Data truncated for column 'i' at row
  1` when it starts with one (`'2020-01-02'`) and 1366 `Incorrect integer
  value: 'abc' for column 'i' at row 1` when not, since 1.13.46.
- **`UNSIGNED` and `ZEROFILL`** on `DECIMAL`, `NUMERIC`, `FIXED`, `FLOAT`,
  `DOUBLE` and `REAL`, `FLOAT(m,d)` and `DOUBLE(m,d)`, and `ZEROFILL` on the
  integer types were 1064. A negative value is out of range. `a - 2` on an
  `UNSIGNED DECIMAL` may be negative, unlike on a `BIGINT UNSIGNED`. `SHOW`,
  `information_schema`, `LIKE`, `CREATE TABLE ... SELECT` and `mysqldump` keep
  the declaration, and results have the `UNSIGNED` and `ZEROFILL` flags.
- **A `ZEROFILL` column is sent with its zeros** (`0004.50` for a
  `DECIMAL(6,2)`): the column itself, also through a view, a derived table or
  `GROUP BY`; not an expression over it. A `FLOAT(m,d)` or `DOUBLE(m,d)` is
  sent with its `d` decimals. The binary protocol carries plain numbers, but a
  `DECIMAL` is text there and has its zeros.
- Not as in MySQL: a `ZEROFILL` column used as text (`CONCAT(d)`,
  `CAST(d AS CHAR)`, `d LIKE '0%'`) has no zeros; `FLOAT` keeps the precision
  of a `DOUBLE` and is sent as one; an expression over a `DOUBLE(m,d)` has no
  fixed number of decimals (`f + 0` is `5.5`, MySQL `5.50`); a recursive CTE's
  column may outgrow the type its first `SELECT` gave it (MySQL: 1264); a
  `VIRTUAL` generated column is stored, so adding one checks the rows there are
  (MySQL checks a `STORED` one only); and
  the deprecation warnings (1681) are not given.

## NULL in a NOT NULL column

Since 1.13.46, measured against MySQL 8.4.3:

- **In strict mode it is 1048**, and a column left out that has no default is
  1364, as before.
- **Outside strict mode the column gets its implicit default** (`0`, `''`,
  `'0000-00-00'`, JSON `null`) with warning 1048: in `INSERT` and `REPLACE` of
  several rows or from a `SELECT` (one warning for a column, however many
  rows), and in every `UPDATE` (one for each row), where the assignments after
  it read the default. With `IGNORE` it is so in any mode. These were errors.
- **It stays 1048** in `INSERT ... VALUES`, `INSERT ... SET` and `REPLACE` of
  one row and their `ON DUPLICATE KEY UPDATE`, and in the `ON DUPLICATE KEY
  UPDATE` of an `INSERT ... SELECT`.
- **A column left out** gets its implicit default outside strict mode and with
  `IGNORE`, with warning 1364 (it was an error, or 1048 with `IGNORE`). An `ENUM`
  gets its first member in any mode, without a warning (it was 1364).
- **`LOAD DATA`** warns of each row with 1263; in strict mode, without `LOCAL`
  or `IGNORE`, that is its error. Columns not in its list get their implicit
  defaults without a warning.
- **`BEFORE` triggers** find the NULL in `NEW.col` and may replace it. One that
  sets it to NULL itself is 1048 in any mode; `IGNORE` leaves out the row. (MySQL
  leaves out the rows after it too, without a warning. ElyraSQL does not.)

## BIT columns

Since 1.13.43, measured against MySQL 8.4.3:

- A `BIT(n)` column is `bit(n)` in `SHOW` and `information_schema`, holds `n`
  bits (1406 in strict mode, all ones and a warning without it), and is sent
  with type BIT and its bytes in the text and the binary protocol. In
  arithmetic and comparisons it is an unsigned number.
- **A column created before stays the `bigint` it was declared as.** `ALTER
  TABLE t MODIFY b BIT(4)` converts it.
- **Where text is read it is a binary string of its bytes**, since 1.13.44:
  over 65, `CONCAT(b)`, `CAST(b AS CHAR)` and `IF(c, b, 'x')` are
  `A`, `LENGTH(b)` is 1, `b LIKE 'A'` and `b REGEXP 'A'` are true, and
  `JSON_ARRAY(b)` is `["base64:type16:QQ=="]`. `HEX(b)`,
  arithmetic and comparisons still read the number, as in MySQL: `b = 65`
  finds the row, and `b = 'A'` compares with 0.
- **A `BIT` stays one**, since 1.13.46, through a scalar subquery, as a
  column of the outer query, in `GROUP_CONCAT` and in `JSON_ARRAYAGG` and
  `JSON_OBJECTAGG` over a window. `IF`, `CASE` and `NULLIF` over `BIT`s give
  bytes; `COALESCE`, `IFNULL`, `GREATEST`, `LEAST` and `ANY_VALUE` give the
  number's digits, as in MySQL. A `TEXT` or `BLOB` column that is assigned a
  `BIT` gets its bytes, a `VARCHAR` its digits. Bytes that are not UTF-8 are
  1366 in a `TEXT` column (cut, with a warning, outside strict mode).
- Not as in MySQL: `SELECT IF(c, b8, b16)` sends the bytes of the wider of two
  (a string function over it has the right number), and so it is through a view
  or a derived table; `IF(c, b, 5)` is `65` where MySQL sends `A` as a
  `DECIMAL`; a window function over a `BIT` is a `BIGINT`. With an index on `b`, MySQL reads the string in `b = 'A'` as
  bits and finds 65; here the index makes no difference. A value over 64 bits
  is 1406, not 1264.

## Table definitions

Since 1.13.43, measured against MySQL 8.4.3:

- `SHOW CREATE TABLE` has MySQL's form, down to `DEFAULT NULL`, quoted
  defaults, `CONSTRAINT t_chk_1 CHECK ((a > 0))` and the table options. MySQL
  reads it back wherever it has the feature; vector and HNSW columns and
  indexes keep ElyraSQL's syntax.
- `ALTER TABLE` places columns with `FIRST` and `AFTER c`, and takes `ADD (a
  INT, b INT)`. All its clauses take effect, or none.
- `RENAME TABLE` takes a list, and swaps tables. There is one database, so
  `RENAME TABLE a TO other.a` is 1049.
- `CHECK`, `CHECKSUM`, `OPTIMIZE`, `REPAIR` and `ANALYZE TABLE` answer in
  MySQL's form; see [DDL](sql/ddl.md#check-checksum-optimize-repair-and-analyze-table).
  `CHECKSUM TABLE` gives another number than MySQL. `CHECK TABLE` and
  `CHECKSUM TABLE` need `SELECT`, the others `SELECT` and `INSERT`.
- A view made with `SELECT *` keeps the columns of that moment. Not yet: with
  `RIGHT JOIN ... USING` or `NATURAL RIGHT JOIN` it follows its tables, and a
  view that lost a column is 1054, not 1356.
- **Writing through views** (since 1.14.2, measured against MySQL 8.4):
  `INSERT`, `REPLACE`, `UPDATE` and `DELETE` of a view over one table, `WITH
  [CASCADED | LOCAL] CHECK OPTION`, `ALTER VIEW`, and `IS_UPDATABLE` and
  `CHECK_OPTION` in `information_schema.VIEWS`; see
  [DDL](sql/ddl.md#writing-through-a-view). Not yet: writing one table of a
  join view (1235).
- `CREATE TABLE (columns) AS SELECT` matches the declared columns with the
  query's by position. MySQL matches them by name, and puts a declared column
  the query does not have before the others.

## Triggers

Since 1.13.39, measured against MySQL 8.4.3:

- **BEFORE triggers run SQL**: queries and subqueries (`SET NEW.seq = (SELECT
  MAX(seq) + 1 FROM t)`), `SELECT ... INTO`, cursors, DML, and `CALL`, also
  with `NEW.col` as an `OUT` argument. They were refused (1235).
- **Row by row**: each row is written with its BEFORE and AFTER triggers
  around it before the next one, so a trigger that reads its own table sees
  the rows before it, in INSERT, UPDATE and DELETE, `REPLACE`, `ON DUPLICATE
  KEY UPDATE` and the multi-table forms. AFTER triggers used to run when all
  rows were written.
- **1442** for a trigger -- or a procedure it calls, or a trigger it fires --
  that writes a table a statement around it uses, by the name of the table or
  through a view. It may read it.
- **One unit**: a statement that fails is undone with what its triggers
  wrote, in a transaction too, which goes on. A trigger's error fails an
  `INSERT IGNORE` too. A procedure called from a trigger may not commit
  (1422) or return rows (1415).
- **`NEW.id` is 0** in a BEFORE INSERT trigger for a row that is to have its
  next `AUTO_INCREMENT` value; it takes it afterwards, unless the trigger set
  one. `LAST_INSERT_ID()` in a trigger is the one from before the statement
  until the trigger's own INSERTs change it, and is the statement's again
  after it.
- Generated columns are computed from what a BEFORE trigger set.
- `NOW()` in a trigger is the time of the statement that fired it.
- **Order**, since 1.13.42: `{FOLLOWS | PRECEDES} other` puts a
  trigger beside another of its table, timing and event (3011 when there is no
  such trigger); without it, it is the last. `ACTION_ORDER` has the place, a
  restart, a dump and `RENAME TABLE` keep it, and one that is dropped leaves no
  gap. Triggers from before run in the order they did, by name.
- **Rights**, since 1.13.42: a trigger runs as its definer, the
  account that creates it or the one `DEFINER` names, whoever's statement fires
  it; one that is no account is 1449 when the trigger fires. Creating one takes
  `ADMIN`. MySQL also asks the definer for `TRIGGER` on the table and for
  `UPDATE` of what it sets in `NEW`; ElyraSQL does not. Triggers from before
  run as administrator.
- Not yet: a value out of its column's range
  that a trigger sets in an `INSERT IGNORE` is clipped with a warning, where
  MySQL fails with 1264; more than 32 triggers that fire one another.

## Stored functions

Since 1.13.39, measured against MySQL 8.4.3. `CREATE FUNCTION` was
refused (1235).

- **`CREATE FUNCTION [IF NOT EXISTS]`, `DROP FUNCTION [IF EXISTS]`, `SHOW
  CREATE FUNCTION`, `SHOW FUNCTION STATUS`**, and
  `information_schema.ROUTINES` and `PARAMETERS`, which has the parameters of
  procedures too. A mysqldump with `--routines` restores, and dumps, them.
- **A call stands wherever an expression may**: in every clause of a query,
  in views, CTEs and subqueries, under aggregates and windows, in INSERT,
  UPDATE and DELETE, in `SET` and `DO`, in triggers, procedures and other
  functions, and in prepared statements. It runs once for each row that needs
  its value.
- **The body** may do what a trigger's may: queries, DML, cursors, handlers,
  `CALL`, temporary tables. MySQL's rules are checked when it is created: a
  `RETURN` (1320), no result set (1415), no commit (1422), no dynamic SQL
  (1336). One that ends without `RETURN` is 1321.
- **Types.** Arguments and the result are converted to the declared types, as
  [local variables](#types-of-local-variables-and-parameters) are: an error in
  strict mode, a warning without it. The result has its declared type in
  result sets, views and `CREATE TABLE ... SELECT`.
- **One unit**: a statement that fails is undone with what its functions
  wrote, in a transaction too. A function may read a table the calling
  statement uses, and not write it (1442). It may not call itself, also not
  through another (1424).
- **Names.** A built-in function hides a stored one of its name from a call
  without the database: `elyra.abs(x)` calls the stored one.
- **Refused in definitions**, as in MySQL: generated columns (3763), CHECK
  (3814), DEFAULT (3770) and index expressions (3758).
- **Rights** are those of [stored routines](#rights-of-stored-routines).
- **Differences.** ElyraSQL has no binary log, so a function that says none of
  `DETERMINISTIC`, `NO SQL` and `READS SQL DATA` is created, as in MySQL with
  `log_bin_trust_function_creators` on (1418 without).
  `CREATE AGGREGATE FUNCTION` and loadable functions (`SONAME`) are refused.
  `UNSIGNED` and `ZEROFILL` on a `DECIMAL`, `FLOAT` or `DOUBLE` parameter,
  variable or result work since 1.13.40 (1064 before); the result of
  a `ZEROFILL` function is sent without its zeros. A user variable a function sets is read in the same statement
  as it was before it (`SELECT f(), @v`). A view whose function was dropped is
  1305, not 1356.
- A statement that calls one evaluates its rows on one thread, and holds the
  result in memory. A call took about 3 microseconds in our measurements.

## Rights of stored routines

Since 1.13.42, measured against MySQL 8.4.3, for procedures and
functions:

- **`EXECUTE`** to call one, **`ALTER ROUTINE`** to alter or drop it (both
  1370 without, whether or not it is there) and **`CREATE ROUTINE`** to create
  one (1044), granted on `*.*`, `db.*` or, but for the last, `ON {PROCEDURE |
  FUNCTION} name`. An account with `ADMIN` needs none of them. They are checked
  when a statement runs and when it is prepared, wherever the call stands.
- **Who creates a routine** gets `EXECUTE` and `ALTER ROUTINE` on it. Without
  `ADMIN` an account may name no other `DEFINER` than itself, nor alter or drop
  what an administrator defined (1227).
- **`SQL SECURITY DEFINER`**, the default, runs the body as the definer, who
  needs `EXECUTE` as well, and **`INVOKER`** as whoever calls it: the caller, or
  the definer of the routine, trigger or view the call stands in.
  `CURRENT_USER()` is that account, `USER()` the connection's.
- **A view's functions** are called by whom the view runs as; without
  `EXECUTE` the view is 1356.
- **`ALTER {PROCEDURE | FUNCTION}`** changes the comment, `SQL SECURITY` and the
  data access. As in MySQL, `COMMENT ''` leaves the comment there is, and the
  body is changed by dropping the routine and creating it.
- **Accounts configured at startup** need no `EXECUTE`, and nobody could grant
  it to them. Through a definer's rights they do no more than their tier
  allows: a `read` account writes nothing through any routine. The same goes
  for the MCP server and embedded connections with a tier, and nothing is
  written through a routine on a replica or a follower.
- **Routines from before 1.13.42** run as they did, until they are
  created again or `ALTER ... SQL SECURITY` says how: anyone may call one, with
  the caller's own rights, and `CURRENT_USER()` is `root@%`. They are shown as
  `INVOKER`, to everyone.
- **Differences.** A revoked `EXECUTE` does not bind an account that still has
  `ADMIN`. A grant on `db.*` is one on `*.*`, as for tables. A call in a CTE
  that no one reads is checked too. There is no `mysql.procs_priv`. Routine
  statements can be prepared (1295 in MySQL). `SET ROLE` in a routine that runs
  as its definer ends with it.

## KILL

Since 1.13.40, `KILL [CONNECTION | QUERY] expr` works as in MySQL 8.4,
with the ids of `CONNECTION_ID()` and `SHOW PROCESSLIST`:

- **`KILL QUERY`** stops the statement the connection is running: 1317 (70100)
  `Query execution was interrupted`. The statement is undone, its transaction
  stays open and the connection goes on. No handler of a stored program takes
  the error, and it ends the rest of a text with several statements. It hits
  the statement that ran when it was sent: on an idle connection it does
  nothing, to the next statement either.
- **`KILL`** or **`KILL CONNECTION`** closes the connection. Its transaction is
  rolled back, and its locks and temporary tables are gone. The client gets no
  error packet, it finds the connection closed; one that kills itself gets 1317
  first.
- **The id** is any expression, read as an integer: `KILL @id`, `KILL
  (SELECT 5)`, `KILL ?` in a prepared statement. One that reads a table or
  calls a stored function is 1235, as in MySQL. An id no connection has is 1094
  `Unknown thread id: 5`, for everyone. Ids belong to one node: connect to the
  node the connection is on.
- **Rights.** An account may kill its own connections, others take `ADMIN`
  (MySQL: `CONNECTION_ADMIN`), its own or by an active role; else 1095 `You are
  not owner of thread 5`. `PROCESS` is not enough.
- **Where.** On a replica, a Raft follower and in a read-only transaction too,
  in stored programs, and without committing the transaction it runs in.
- **When it takes effect.** The running statement looks for it where it looks
  for `ELYRASQL_QUERY_TIMEOUT_MS`: in its row loops, between the statements of
  a stored program, while it waits for a lock and between the batches of its
  result. Between two looks it runs on, normally for milliseconds.
- **Commits are not interrupted.** Once a write has been handed to the storage
  -- to the Raft log on a cluster, to the replicas with synchronous
  replication -- the statement waits for the outcome and reports that, and the
  kill comes too late, as if the statement had ended before it. So 1317
  always means that the statement's own write was not made (what a procedure
  committed before it was killed stays). A `COMMIT` that has begun cannot be
  interrupted either; `KILL CONNECTION` closes the connection after it.
- **Differences.** `KILL CONNECTION` of a connection that runs a statement
  closes it when the statement stops, not before. "Its own connections" are
  those of the same `'name'@'host'` account; MySQL compares the name alone.

### Clients that leave, and shutdown

Since 1.13.44:

- **A query whose client has disconnected is stopped**, as by `KILL
  CONNECTION`, a second or two after the client left. The server looks once a
  second, at queries that have run for a second.
- **A statement that writes runs to its end** and is committed, as in MySQL,
  whether or not its client waits: `INSERT ... SELECT`, `CALL`, a `SELECT` that
  calls a stored function, and the statements before the last of a text with
  several.
- A client that closes only its sending side and waits for the answer is taken
  for one that left. No MySQL client does.
- **At shutdown (SIGTERM, SIGINT) running statements are stopped** where `KILL`
  would stop them. One that writes is undone, or finishes if its write was
  already handed to the storage. The process used to wait for a running query,
  however long it took.

## Warnings

Since 1.13.34 each session has MySQL's diagnostics area, measured against
MySQL 8.4.3:

- **What clears it.** Every statement clears it as it starts, `SELECT`,
  `SET`, `BEGIN` and `SHOW VARIABLES` included, except the diagnostic
  statements that read it: `SHOW WARNINGS [LIMIT [offset,] n]`, `SHOW
  ERRORS`, `SHOW COUNT(*) WARNINGS` and `SHOW COUNT(*) ERRORS`.
  `@@warning_count` and `@@error_count` are the last statement's counts (the
  `SELECT` reading them clears them). A failing statement leaves its error
  in it: `SHOW WARNINGS` lists `Error | 1146 | ...`, and it counts as a
  warning and an error. Each statement of a multi-statement batch has its
  own; a `CALL` ends with its last statement's.
- **Levels and limits.** Note, Warning and Error. `@@max_error_count`
  (default 1024, 0 to 65,535) caps the conditions kept, while
  `@@warning_count` counts them all. `SET sql_notes = 0` drops notes.
- **On the wire.** The warning count is in the OK and EOF packets of the
  text protocol, every result of a multi-statement batch and of a `CALL`,
  and `COM_STMT_EXECUTE`, and in the `Warnings:` of the info text; a
  diagnostic statement's own packet counts none, as MySQL's does.
- **What raises one.**
  - 1441 `Datetime function: datetime field overflow` (NULL) for a date
    function past 9999-12-31 or before day 0: `DATE_ADD`, `DATE_SUB`, `+
    INTERVAL`, `ADDDATE`, `SUBDATE`, `TIMESTAMPADD`; `add_time field
    overflow` for `ADDTIME`/`SUBTIME`/`TIMESTAMP(a, b)`, `from_days field
    overflow` for `FROM_DAYS`. In strict mode an INSERT or UPDATE (and a
    stored program's local variable) fails with error 1441 instead, as in
    MySQL. A result in year 0 is `0000-00-00`, with its time.
  - 1292 `Truncated incorrect time value` for `ADDTIME` clipped to
    ±838:59:59, and `Truncated incorrect DOUBLE value` for a string read as
    a number in arithmetic (`'2024x' + 0`), in a math function
    (`ABS('3x')`), as a truth value (`IF('1x', ...)`, `NOT 'abc'`) and
    compared with a number (`'12abc' = 12`, `IN`, `BETWEEN`, `CASE`). A
    constant compared with a column warns once a statement, as in MySQL; a
    string column once for each row whose value is no number.
  - 1292 `Truncated incorrect INTEGER value` / `DECIMAL value` / `DOUBLE
    value` for `CAST` and `CONVERT` of a string to SIGNED, UNSIGNED,
    DECIMAL, DOUBLE or FLOAT that is not all a number, read as MySQL reads
    it (`CAST('12abc' AS SIGNED)` is 12, `CAST('1e3' AS SIGNED)` 1, a value
    past the range saturates); 1105 when SIGNED or UNSIGNED wraps around;
    1264 `Out of range value for column 'CAST(...)'` with the value clamped
    for a DECIMAL(M,D) too small (`CAST(1000 AS DECIMAL(5,2))` is 999.99).
  - 1292 `Incorrect datetime value` (NULL) for a string or number that is no
    date, read by `CAST(... AS DATE|DATETIME)`, `DATE`, `TIMESTAMP`, `YEAR`,
    `MONTH`, `DAYOFWEEK`, `TO_DAYS`, `DATEDIFF`, `DATE_ADD`, `DATE_FORMAT`,
    `TIMESTAMPDIFF` and the other date functions, and `Truncated incorrect
    date value` for one with text after the date (`'2024-01-01x'`, read as
    the date); `Truncated incorrect time value` for `TIME`, `HOUR`,
    `CAST(... AS TIME)`. `YEAR`, `MONTH` and `DAY` read a zero part without
    one, as MySQL does.
  - A DATE or DATETIME column compared with a constant string that is no
    date (`WHERE d = 'garbage'`, `d IN ('2024-02-30')`) fails with 1525
    `Incorrect DATE value: 'garbage'` after warning 1292 `Incorrect date
    value: 'garbage' for column 'd' at row 1`, in a SELECT too, as in MySQL;
    one with text after the date is read as the date with that warning. A
    number that is no date (`d = 20241301`) warns too.
  - 1411 `Incorrect datetime value: '...' for function str_to_date` (NULL)
    for a `STR_TO_DATE` whose string does not match its format, or gives no
    date (`2024-02-30`, a zero date, a zero month or day), and 1292
    `Truncated incorrect date value` for text left after the format. A
    format with only time specifiers gives a TIME, one with only date
    specifiers a DATE.
  - 1365 `Division by 0` for `/`, `DIV`, `%` and `MOD` under
    `ERROR_FOR_DIVISION_BY_ZERO`, which is in the default `sql_mode` (see
    zero dates below): `SELECT 1/0` is NULL with the warning, and a strict INSERT,
    UPDATE or DELETE fails with it.
  - In strict mode an INSERT, UPDATE, DELETE, `INSERT ... SELECT` or
    `CREATE TABLE ... SELECT` fails with the 1292 or 1411 instead, its
    `WHERE` included (`DELETE FROM t WHERE varchar_col = 5` over a value
    that is no number), as in MySQL; 1105 stays a warning. `IGNORE` keeps
    the warning.
  - 3135 when `sql_mode` is set to a strict mode without all of
    `NO_ZERO_DATE`, `NO_ZERO_IN_DATE` and `ERROR_FOR_DIVISION_BY_ZERO`, or
    to one of them without a strict mode.
  - 1265 for a string cut to its column (note 1265 when only spaces are cut
    off a `VARCHAR` or TEXT), for a non-member of an `ENUM`, for a date, time
    or number string MySQL reads only in part (`'12x'` in an INT); 1264 for
    a DATE or DATETIME out of range outside strict mode (`'2024-02-30'`, and
    the zero date or a zero month or day the modes below refuse); 1366 for a
    string with no number for an integer or DECIMAL column; 1264 for an
    integer clamped to its column; 1048 for NULL made the implicit default (see
    [below](#null-in-a-not-null-column)), 1364 for a column left out; 1062 and 3819 for a row `IGNORE` skips. Row numbers are the
    statement's.
  - Note 1051 `Unknown table 'db.t'` for `DROP TABLE|VIEW IF EXISTS` of a
    missing one, note 1050 `Table 't' already exists` for `CREATE TABLE IF
    NOT EXISTS`.
- **Zero dates.** The default `sql_mode` is MySQL 8.4's:
  `ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,
  ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION` (up to 1.13.34 it was
  `STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION`). With `NO_ZERO_DATE` a strict
  INSERT or UPDATE refuses `'0000-00-00'` (and `0`) with 1292, and outside
  strict mode stores it with warning 1264; with `NO_ZERO_IN_DATE` the same
  for a zero month or day (`'2024-00-10'`). Without `NO_ZERO_DATE` the zero
  date is stored, and `CAST`, `DATE` and `STR_TO_DATE` give it, without a
  warning. A zero date default created without them is stored by an INSERT
  that leaves the column out (`INSERT INTO t VALUES ()`), under them too, as
  in MySQL. A `DEFAULT` that is no date, or a zero date these modes refuse,
  is 1067 `Invalid default value` in strict mode (`CREATE TABLE`, `ALTER
  TABLE ... ADD|MODIFY|CHANGE`), a warning outside it. `SET sql_mode =
  'TRADITIONAL'` is listed as MySQL lists it.
- **Not yet.** See [limitations](limitations.md) for the warnings MySQL
  raises that ElyraSQL does not.

## Laravel / Eloquent

ElyraSQL runs Laravel migrations (schema builder), Eloquent models and
relationships, the query builder, transactions, and pagination. Point the
`mysql` connection at ElyraSQL and set the database name to `elyra` (used as the
`information_schema` schema for `Schema::hasTable`/`hasColumn` and `SHOW`):

```php
// config/database.php  -> connections.mysql
'host'     => env('DB_HOST', '127.0.0.1'),
'port'     => env('DB_PORT', '3307'),
'database' => env('DB_DATABASE', 'elyra'),
'options'  => [
    // Recommended: client-side prepared statements. Native prepares work, but
    // PREPARE reports no result columns unless ELYRASQL_STMT_DESCRIBE is on
    // (see below); emulation sends fully-formed queries.
    PDO::ATTR_EMULATE_PREPARES => true,
],
```

With that setting a full Eloquent workload -- `Schema::create` (including
`$table->id()`, `foreignId()->constrained()`, indexes), model CRUD with
`lastInsertId`, `hasMany`/`belongsTo`, eager loading, `withCount`, query-builder
joins/aggregates/`groupBy`+`having`, `updateOrInsert`, transactions and
cascading deletes -- runs cleanly.

Since 1.7.0 this is exercised against real applications rather than only
synthetic tests: the migration and test suites of four commercial Laravel
codebases run against ElyraSQL, the largest with 469 migration files. The
compatibility fixes that came out of that work are covered by 103 end-to-end
tests through the wire protocol, which run on every pull request alongside a
query battery compared differentially against MySQL 8.4.

!!! note "`php artisan migrate` and `CREATE DATABASE`"

    ElyraSQL has one logical database, `elyra`. `CREATE DATABASE IF NOT EXISTS`
    (which is what Laravel's `MigrateCommand` issues when the configured database
    is missing) succeeds as a no-op, as does `DROP DATABASE IF EXISTS` for a
    database that does not exist here. An **unconditional** `CREATE DATABASE`
    fails, because that caller is asking for an isolated database it would not
    get — before 1.7.0 it silently "succeeded" and every connection kept sharing
    `elyra`.

## Verified clients

- `mysql` / `mariadb` command-line clients
- PyMySQL, mysql-connector-python
- PHP PDO / Laravel Eloquent
- Rust drivers `sqlx` and `mysql_async` (the latter backs ElyraSQL's own
  observability sink — DB-verified end to end)
- DBeaver, MySQL Workbench (via the standard MySQL driver)
- Any language driver that speaks the MySQL protocol

### Authentication plugin

ElyraSQL advertises **`mysql_native_password`** by default. This is the pragmatic
choice for driver compatibility: the client completes the simple challenge/response
handshake (`SHA1(SHA1(password))`) with no key exchange, so PDO, PyMySQL,
mysql-connector, `sqlx`, and `mysql_async` all connect out of the box.

`caching_sha2_password` (MySQL 8's default) is available opt-in via
`ELYRASQL_AUTH_PLUGIN=caching_sha2_password`. ElyraSQL performs **full
authentication** every time (it keeps no fast-auth cache): the password is read
over the TLS channel, or — on a plaintext connection — RSA-encrypted with the
server's public key and decrypted server-side. Prefer **TLS** when using it, and
note that some drivers (e.g. `mysql_async`) are happiest on `mysql_native_password`
and may stumble on the full-auth exchange — the default already avoids this.

## Character set and collation

The default character set is `utf8mb4` and the default collation is
`utf8mb4_0900_ai_ci`, matching MySQL 8. The collation is case- **and**
accent-insensitive: `'café' = 'cafe'`, `'Straße' = 'Strasse'`, `'ae' = 'æ'`, and
ordering interleaves non-ASCII with ASCII (`Ærlig, ål, Ape, cafe, cat, øl, zz`).

The folding table is derived from MySQL's own `WEIGHT_STRING` output, so equality
and ordering agree with MySQL for Latin text. Characters that have their own
primary weight in MySQL (`þ`, `ŋ`, `ı`) are case-folded but not reduced to ASCII,
and non-Latin scripts (Greek, Cyrillic, CJK) order by codepoint rather than full
UCA weights.

`utf8mb4_0900_as_ci` is supported too, for a column, a table or one expression:
case-insensitive like the default, but `'blå' <> 'bla'` and `'ø' <> 'o'`. Letters
sort first and accents only decide between strings of the same letters (`cote,
coté, côte, côté`). Its table also comes from `WEIGHT_STRING`, and covers what
the default collation's does not: a no-break space equals a space, and `a` with
a combining ring equals `å`. Letters that are not Latin compare by themselves,
with their accents, and order by codepoint.

`utf8mb4_unicode_ci`, the default of Laravel and of MySQL 5.7 applications, is
supported as well: accents do not count, but `ø`, `æ`, `đ` and `ł` are letters of
their own (`'bø' <> 'bo'`), which sort behind `o`, `a`, `d` and `l`, and spaces at
the end do not count (`'a' = 'a '`), except to `LIKE`. Punctuation sorts as in
MySQL. Unlike in MySQL, two different emoji are not equal.

A database created by ElyraSQL before 1.5.0 is migrated automatically on first
open: text index entries are rebuilt and text primary keys re-keyed, before any
connection is accepted. Databases whose indexed text is pure ASCII are unaffected.

## Result-column metadata

Result columns carry the collation and declared width MySQL sends, because
clients use both to compute display widths: a character column advertises its
limit **in bytes** under its collation, and the client divides by the charset's
bytes per character. So a `VARCHAR(32)` reports 128, and a driver that knows
utf8mb4 shows 32.

Measured against MySQL 8.4, on a table declared
`(a VARCHAR(32), b CHAR(8), c TEXT, d VARBINARY(16), e BINARY(4), f BLOB,
g JSON, h INT, i BIGINT UNSIGNED, j DECIMAL(10,2))`:

| column | width | collation | type code |
|---|---:|---:|---|
| `VARCHAR(32)` | 128 | 255 | matches |
| `CHAR(8)` | 32 | 255 | `VAR_STRING`, MySQL sends `STRING` |
| `TEXT` | 262140 | 255 | `VAR_STRING`, MySQL sends `BLOB` |
| `VARBINARY(16)` | 16 | 63 | `BLOB`, MySQL sends `VAR_STRING` |
| `BINARY(4)` | 4 | 63 | `BLOB`, MySQL sends `STRING` |
| `BLOB` | 65535 | 63 | matches |
| `JSON` | 4294967295 | 63 | matches |
| `INT` | 11 | 63 | matches (since 1.13.23) |
| `BIGINT UNSIGNED` | 20 | 63 | matches |
| `DECIMAL(10,2)` | 12 | 63 | matches |

Widths and collations agree with MySQL. Every integer is stored as a 64-bit
integer, but a `TINYINT`, `SMALLINT`, `MEDIUMINT` or `INT` is advertised as
its declared type (`TINY`, `SHORT`, `INT24`, `LONG`) with MySQL's width, and
sent that wide over the binary protocol. The type-code differences come from
collapsing all character types onto one storage type and all binary types onto
another; drivers decode both correctly, but a client that inspects type codes
will see `VAR_STRING` where MySQL says `STRING` or `BLOB`.

Tables created before 1.9.1 have no stored declaration and advertise the
unbounded width for character and binary columns.

## Statement forms

Since 1.13.42, each in text and prepared statements and in stored
programs, and with the privileges its plain form takes:

- **Index hints**: `USE|FORCE|IGNORE {INDEX|KEY} [FOR JOIN|ORDER BY|GROUP BY]
  (...)`, several to a table, in `SELECT`, `UPDATE` and `DELETE`. They change
  no plan: ElyraSQL chooses its indexes itself. An index that does not exist
  is 1176. Optimizer hints, `/*+ ... */`, are comments.
- `SELECT STRAIGHT_JOIN` and `a STRAIGHT_JOIN b [ON ...]` are an inner join,
  whose order the server still chooses. `HIGH_PRIORITY`, `SQL_NO_CACHE`,
  `SQL_SMALL_RESULT`, `SQL_BIG_RESULT` and `SQL_BUFFER_RESULT` are taken and
  change nothing.
- **`SQL_CALC_FOUND_ROWS` and `FOUND_ROWS()`**, with a `UNION` too. The query
  then reads every row, whatever its `LIMIT`.
- **`TABLE t`** and **`VALUES ROW(...), ...`** as statements, in derived
  tables, `UNION`, subqueries, `INSERT` and `CREATE TABLE ... AS`.
  `VALUES ROW(3), ROW(1) ORDER BY column_0` is sorted; MySQL 8.4.3 takes the
  `ORDER BY` and returns the rows as written.
- **`t PARTITION (p0, ...)`** reads and writes only those partitions; an
  unknown one is 1735, and a row written outside them 1748.
- **`REPLACE ... SET`**, `REPLACE ... VALUES ROW(...)`, `DEFAULT` and the
  columns set before it in a `VALUES` list.
- **`UPDATE` and `DELETE` over a join** when the table has no primary key. A
  row that the join finds several times is changed once. `ORDER BY` and
  `LIMIT` there are 1221. A table that is not one to write to -- a view, a
  derived table, a CTE -- is 1288; MySQL writes through simple views there too.
  `SET a.x = b.y` reads the row as the join found it, also when `b.y` is set
  in the same statement; MySQL's answer then depends on its plan. A `DELETE`
  of a parent and its cascading children counts both, where MySQL's count
  depends on the order.
- **`WITH ... UPDATE`, `WITH ... DELETE`** and `INSERT INTO t (WITH ...)`. A
  CTE that reads the table written is 1093, as a subquery that does. Refused
  here and not in MySQL: a CTE with the name of the table written, as `WITH t
  AS (...) UPDATE db.t`.
- **`c = DEFAULT` and `DEFAULT(c)`** in `UPDATE`, `ON DUPLICATE KEY UPDATE`
  and, the second, `INSERT ... VALUES` (since 1.14.2). A column without a
  default is 1364, one whose default is an expression 3773 for `DEFAULT(c)`.
  Not yet: `DEFAULT(c)` in a `SELECT` or a `WHERE` (1235).
- **`DELETE [LOW_PRIORITY] [QUICK] [IGNORE]`** (since 1.14.2). With `IGNORE` a
  row that a foreign key refers to stays, with 1451 as a warning. The other
  two change nothing.
- **`INSERT INTO t VALUE (...)`** and ODBC's `{OJ a LEFT JOIN b ON ...}` (since
  1.14.2).
- **`SAVEPOINT` outside a transaction** does nothing, and `ROLLBACK TO` and
  `RELEASE` are 1305. With `autocommit = 0` it begins the transaction.
- **`JSON_TABLE`** in `FROM`, with `NESTED PATH`, `FOR ORDINALITY`, `EXISTS
  PATH`, `ON EMPTY` and `ON ERROR`. The document can be a column of a table
  before it (`FROM t, JSON_TABLE(t.j, ...) j`, `t LEFT JOIN JSON_TABLE(t.j,
  ...) j ON ...`) or of the outer query. The rows are held in memory and
  count against `ELYRASQL_JOIN_MAX_ROWS`. Not yet: columns of type `ENUM`,
  `SET`, `BIT` or a spatial type (1235), `CHARACTER SET` and `COLLATE` on a
  column (1064), and a document from a table outside the parentheses of a
  join (`a LEFT JOIN (JSON_TABLE(a.j, ...) j JOIN b ...)`, 1054). `EXISTS` and
  `IN` over a `JSON_TABLE` of the outer row find the rows there are; MySQL
  8.4.3 finds none unless its semijoin is turned off.
- **`LATERAL` derived tables** (`FROM t, LATERAL (SELECT ... WHERE u.a = t.a
  ORDER BY ... LIMIT 2) x`, `t LEFT JOIN LATERAL (...) x ON ...`) read the
  columns of the tables before them, qualified or not, as in MySQL. The query
  runs once for each distinct set of the values it reads, or once if it reads
  none; its rows are held in memory and count against
  `ELYRASQL_JOIN_MAX_ROWS`. The right side of a `RIGHT JOIN` cannot read the
  left (1054), as in MySQL. Not yet: one that reads a table outside the
  parentheses of a join (`a LEFT JOIN (b JOIN LATERAL (SELECT a.x) l) ON ...`,
  1054), and one that assigns a user variable (1235).

`XA` and `HANDLER` are not supported.

## Differences and gaps

ElyraSQL implements a focused, growing subset of MySQL SQL. Notable current
gaps:

- Subqueries (`WHERE`, SELECT-list, `JOIN ... ON` and `UPDATE ... SET`,
  correlated + uncorrelated, **including over joins**), derived tables, CTEs including **`WITH RECURSIVE`**, `HAVING`,
  window functions with explicit frames and named windows,
  `GROUP BY ... WITH ROLLUP` and set operations are supported.
- A recursive CTE works as in MySQL:
  - A `LIMIT` / `OFFSET` on its body applies to all its rows and ends the
    recursion once that many exist, and an `ORDER BY` there is 1235.
  - It may run `@@cte_max_recursion_depth` iterations (default 1000,
    settable per session); one more is 3636.

  Unlike MySQL, which spills to disk, its rows are held in memory. A CTE that
  would hold more than `ELYRASQL_CTE_MAX_BYTES` (default 1 GiB) is refused
  with an error naming that setting.
- Views, **materialized views**, row-level triggers, and stored procedures
  (parameters, local and session variables, `IF`/`CASE`/`WHILE`/`LOOP`/
  `REPEAT`, cursors, condition handlers, `SIGNAL`, `RESIGNAL`, `GET
  DIAGNOSTICS`) are supported, and so are
  [stored functions](#stored-functions); scheduled events are not. A `WRITE` account may create and refresh a
  materialized view (MySQL has none), reading through it only what it may
  read itself. Its query must be a single `SELECT`.
- **Roles work as MySQL's with `activate_all_roles_on_login = ON`**: every
  granted role is active at login, and `@@activate_all_roles_on_login` is 1
  (it cannot be set). `SET ROLE DEFAULT | NONE | ALL | ALL EXCEPT ... | r1, r2`
  changes the roles that count on the session, `SET DEFAULT ROLE NONE | ALL |
  r1, r2 TO u` (an account's own, or anyone's with `ADMIN`) sets what `SET ROLE
  DEFAULT` activates, and `CURRENT_ROLE()` answers as MySQL does
  (`` `r1`@`%`,`r2`@`localhost` ``, sorted, or `NONE`), the session's roles in a view
  or column `DEFAULT` too. A procedure or trigger runs as its definer
  `root@%`, who has no roles: there `CURRENT_ROLE()` is `NONE` and `SET ROLE`
  lasts for the body alone, as MySQL treats a definer's roles (MySQL's
  definer is the account that created it). `SET DEFAULT ROLE` is refused in
  a read-only transaction (1792), as `GRANT` is. A role not granted is 3530
  (`` `r`@`%` is not granted to `u`@`%` ``), `SET DEFAULT ROLE ALL TO` an
  unknown account 3523, and another account's default roles without `ADMIN`
  1227. A session's active roles are fixed when activated, at login or by
  `SET ROLE` (`ALL` is the roles granted then): a role granted later counts
  after the next `SET ROLE` or login, one revoked gives nothing from the next
  statement on but is still listed by `CURRENT_ROLE()`, and
  `COM_RESET_CONNECTION` keeps them, all as in MySQL. Roles have hosts
  (`CREATE ROLE 'r'@'localhost'`, `%` by default, lower-cased), shown by
  `CURRENT_ROLE()`, `SHOW GRANTS`, `mysql.user`, `mysql.role_edges`,
  `mysql.default_roles` and the errors; `'r'@'%'` and `'r'@'localhost'`
  are two roles. Differences: `information_schema.applicable_roles` /
  `enabled_roles` do not exist; `mandatory_roles` is not supported.
- **Accounts are `'name'@'host'`**, as in MySQL 8.4: users and roles alike,
  in `CREATE`/`DROP`/`ALTER USER`, `SET PASSWORD`, `GRANT`, `REVOKE`, `SHOW
  GRANTS`, `CURRENT_USER()` (`u@localhost`), `mysql.user`, view definers and
  the errors (1396, 1410, 1141, 1133, 3162/3163 notes, with MySQL's texts).
  A login uses the most specific account whose host matches the client
  (see [security](security.md)); a loopback client is `localhost`, as
  MySQL resolves it, so `USER()` is `u@localhost`. Differences: ElyraSQL
  resolves no host names (a remote client matches by address only, as with
  `skip_name_resolve`); anonymous accounts (`''@'host'`) are refused, and a
  login MySQL would give one is refused (1045); an account holds only its
  own privileges, where MySQL also applies database, table and column
  grants made to another account of the same name whose host matches the
  client; names with `::` in them or ending in `:` are refused (1235);
  a role created by 1.13.35 at a host other than `%` keeps its bare name,
  so `'r'@'%'` cannot be created beside it until it is dropped and created
  again; the open sessions of a dropped account hold nothing from their
  next statement, even once an account of the same name and host is
  created again, where MySQL keeps their global privileges until they end
  and gives them the new account's; `CREATE USER` and `CREATE ROLE` refuse
  the name of an account configured at startup (1235); with the password policy on, `IDENTIFIED WITH
  mysql_native_password AS ''` is refused as `IDENTIFIED BY ''` is.
- **`RENAME USER a TO b [, c TO d]`** (since 1.13.38) takes the
  account's password, lock, grants at every level, granted roles and default
  roles with it, in one write: the pairs are read in order, so accounts can
  be swapped, and all are renamed or none (1396 names the old account of
  each pair that cannot be). As in MySQL, an account that is granted to
  another as a role is 3532, and a view keeps the definer it was created
  with (warning 4005): it runs as whatever account that matches now, or is
  refused. Differences: it needs ADMIN, as the other account statements do
  (MySQL: `CREATE USER`); an account configured at startup is refused as the
  old or the new name (1235), and so is `root` as the old name on a server
  started without accounts; an open session of the renamed account holds
  nothing from its next statement, where MySQL lets it keep its global
  privileges until it ends.
- **`SHOW CREATE USER {user | CURRENT_USER()}`** (since 1.13.38)
  writes what MySQL 8.4 writes, with ElyraSQL's own password form (`IDENTIFIED
  WITH 'mysql_native_password' AS '*hash'`). An account may ask for itself;
  for another it takes a global SELECT (1044 on `mysql` otherwise, whether
  the account exists or not). The hash is shown only to an account that has
  ADMIN too, `<secret>` to others; MySQL shows it to any account with that
  SELECT. The password of an account configured at startup is `<secret>` to
  all. The `DEFAULT ROLE` clause it writes is not taken by ElyraSQL's
  `CREATE USER`: use `SET DEFAULT ROLE`.
- **Account clauses.** `ACCOUNT LOCK` / `UNLOCK` (3118 at login, as in
  MySQL), `IDENTIFIED BY 'pw'`, `IDENTIFIED WITH mysql_native_password |
  caching_sha2_password [BY 'pw' | AS '*hash']` (a `mysql_native_password`
  hash only; MySQL 8.4 has that plugin off by default and answers 1524),
  several accounts in one `ALTER USER`, and the defaults `SHOW CREATE USER`
  writes (`REQUIRE NONE`, `PASSWORD EXPIRE DEFAULT | NEVER`, `PASSWORD
  HISTORY DEFAULT`, zero limits, ...). Refused with 1235: `PASSWORD EXPIRE`
  and its intervals, `REQUIRE` anything but `NONE`, non-zero resource
  limits and `FAILED_LOGIN_ATTEMPTS`, `COMMENT`, `ATTRIBUTE`, `DEFAULT
  ROLE` in `CREATE`/`ALTER USER`, random passwords (`IDENTIFIED BY RANDOM
  PASSWORD`, `TO RANDOM`), `REPLACE` / `RETAIN CURRENT PASSWORD`, other
  plugins, a `caching_sha2_password` hash.
- **Account statements are read to their end** (since 1.13.46).
  `DROP USER a x`, `SHOW GRANTS FOR a, b`, `GRANT SELECT ON *.* TO a,` and the
  like are 1064, where the rest was ignored and the statement carried out; so
  are names that are none (`1`, `x-y`, a reserved word without quotes). `'a'@`
  is the account at the empty host, not at `%`. Escapes in a password are
  read (`'a\\b'` is `a\b`). Refused with 1235, where they were ignored: `INSERT`,
  `UPDATE` and `REFERENCES` on columns, `WITH GRANT OPTION` for less than `ALL
  PRIVILEGES`, `WITH ADMIN OPTION`, `GRANT ... AS`, `SHOW GRANTS ... USING`. A
  privilege MySQL does not have is 1149; one it has and ElyraSQL has not
  (`TRIGGER`, `CREATE VIEW`, `PROCESS`, ...) is accepted and gives nothing, and
  no privilege view lists it. `GRANT` does not check that the table or
  column exists (MySQL: 1146, 1054), and `REVOKE` of a grant that is not there
  succeeds (MySQL: 1141, 1147).
- **`information_schema.USER_PRIVILEGES`, `SCHEMA_PRIVILEGES`,
  `TABLE_PRIVILEGES`, `COLUMN_PRIVILEGES`** (since 1.13.46) have
  MySQL's columns and rows, one for each privilege, `USAGE` for an account with
  none, and show an account without a global `SELECT` its own rows only (see
  [security](security.md)). Differences: the privileges are the ones ElyraSQL
  has, its own `TRUNCATE` among them; `SCHEMA_PRIVILEGES` is empty, as a grant
  on `db.*` is a global one and listed in `USER_PRIVILEGES`; accounts are listed
  by host and name, where MySQL has an order of its own.
- Refused privileges are MySQL's 1142 (table), 1143 (column), 1227 (account
  statements), 1044 and 1045 (`GRANT` on `db.*` and `*.*`), with MySQL's
  text. The host in 1142/1143 is `USER()`'s (`localhost` for a loopback
  client, as in MySQL), in 1044/1045 the account's. Still ElyraSQL's
  own 1105: `UPDATE ... WHERE` without SELECT (1142 for the table where MySQL
  gives 1143 for the column; so is an `ON DUPLICATE KEY UPDATE` that reads
  the row), triggers, `LOCK TABLES`,
  `LOAD DATA`, `BACKUP`, `FLUSH`, and every refusal on a read-only node.
- `ALTER TABLE` supports add/drop/rename/`MODIFY`/`CHANGE` column, rename table,
  `ADD INDEX`/`KEY`/`UNIQUE` (with backfill), **`ADD PRIMARY KEY`** (with an
  atomic table recluster), **`ADD FOREIGN KEY`** and **`ADD CHECK`**. In strict
  mode each change is checked against the existing rows, and refused with
  MySQL's error when one breaks it (1138 for NULL, 1264, 1265, 1406, 1292,
  1062, 1452, 3819). `UNIQUE` on a column in `ADD COLUMN`, `MODIFY` and
  `CHANGE` builds its unique index (since 1.13.31; it was dropped), and
  `UNIQUE KEY` on a column is accepted. A key declared without a name is
  named as MySQL names it: after its first column, `a_2`, `a_3`, ... when
  that is taken (tables created before 1.13.31 keep their `uniq_<col>` and
  `<table>_<cols>_idx` names). A name given twice is 1061, and a second
  primary key 1068. `SHOW CREATE TABLE` echoes
  `CHECK` and `FOREIGN KEY` constraints (with their referential actions) since
  1.8.0, so its output can be replayed without losing them.
  Since 1.14.2 also, alone or beside other clauses: **`DROP PRIMARY KEY`** (with
  `ADD PRIMARY KEY` for another one; 1075 when an AUTO_INCREMENT column is left
  without a key, 1553 when a foreign key needs it), `ADD FULLTEXT [INDEX |
  KEY]`, `RENAME INDEX a TO b` (two may swap names), `ALTER INDEX i {VISIBLE |
  INVISIBLE}`, and `ALTER {CHECK | CONSTRAINT} c [NOT] ENFORCED`, which checks
  the rows when it turns one on (3819). The count of affected rows of an
  `ALTER TABLE` is always 0, where MySQL counts the rows it copied.
- **`[NOT] ENFORCED`** after a `CHECK` (since 1.14.2) is shown by `SHOW CREATE
  TABLE` and `information_schema.TABLE_CONSTRAINTS`.
- **`NCHAR`, `NVARCHAR`, `NATIONAL [VAR]CHAR`** and `CHAR VARYING` are `CHAR` and
  `VARCHAR` (since 1.14.2), in utf8mb4, where MySQL makes the national ones
  utf8mb3.
- **`information_schema.STATISTICS`** has all of MySQL's columns, in its order,
  since 1.14.2 (`IS_VISIBLE`, `INDEX_COMMENT`, `EXPRESSION`, ...).
- **Partitions**: a row in none of them is 1526 and a key without the
  partitioning columns 1503, and their `ALTER TABLE` clauses work, since 1.14.2
  (see the [limitations](limitations.md#partitioning)).
- **`CREATE TABLE (columns, keys) [IGNORE | REPLACE] SELECT`** (since 1.14.2): the
  columns the query lacks come first, with their defaults, and a taken key is
  1062, skipped or replaced. Nothing is left of a statement that fails. A foreign
  key there is 3978, as in MySQL.
- Table options, in `CREATE TABLE` and as `ALTER TABLE` specifications:
  `AUTO_INCREMENT = n` sets the next value (no lower than one past the largest
  in the column, as in MySQL) and `COMMENT = '...'` is kept and shown by
  `SHOW CREATE TABLE`, `SHOW TABLE STATUS` and `information_schema.TABLES`.
  The table's collation (`COLLATE`, or a `CHARSET`'s default one) is what its
  text columns take unless they name their own, at CREATE TABLE and for the
  columns ALTER TABLE adds or redefines later; `CONVERT TO CHARACTER SET`
  converts every text column. `ENGINE`, `ROW_FORMAT`, `FORCE` and InnoDB's
  tuning options are accepted and change nothing.
- A broad scalar function library (string, math, date/time, JSON, `MD5`/`SHA1`/
  `SHA2`, `HEX`/`UNHEX`, `FORMAT`, `FIND_IN_SET`, `FROM_UNIXTIME`, ...),
  statistical and bitwise aggregates (`STDDEV*`, `VAR*`, `BIT_OR`/`AND`/`XOR`),
  `LAST_INSERT_ID()`/`ROW_COUNT()`, `@@`system variables, and `CONVERT()`. The
  MySQL shorthands `INSERT ... SET` and the `<<`/`>>`/`~` bitwise operators all
  work. `LOAD DATA INFILE` reads a server-side file using bounded bulk insert
  units; client-streamed `LOAD DATA LOCAL INFILE` is not supported.
- **JSON is stored in MySQL's normal form** (since 1.13.11): keys sorted
  shorter first then by bytes, the last of a duplicated key kept, `", "` and
  `": "` between members, numbers in JSON text read as integers or doubles
  (`1.50` is `1.5`), a JSON function's DECIMAL kept with its scale
  (`JSON_ARRAY(1.50)` is `[1.50]`). A document is kept as text, not MySQL's
  binary form; rows stored by an earlier version keep their text until
  rewritten (`UPDATE t SET j = CAST(j AS CHAR)`). A double in JSON text with
  16 or 17 significant digits can read back one unit in the last place apart
  from MySQL, whose parser does not always land on the nearest double.
  Since 1.13.12 `CAST(... AS JSON)`, `JSON_MERGE_PATCH`,
  `JSON_MERGE_PRESERVE`, `JSON_ARRAYAGG`, `JSON_OBJECTAGG`, `JSON_PRETTY`,
  `JSON_SEARCH`, `JSON_DEPTH`, `JSON_ARRAY_APPEND`, `JSON_ARRAY_INSERT` and
  `JSON_OVERLAPS` work as in MySQL, with its error codes. `v MEMBER OF
  (doc)` and `JSON_VALUE(doc, path [RETURNING type] [... ON EMPTY] [... ON
  ERROR])` work as in MySQL, with its conversions and error codes; a
  RETURNING `FLOAT` is kept as `DOUBLE`. A path leg `[0]` on a value that is
  not an array is the value itself, as in MySQL. `JSON_CONTAINS_PATH` and
  `JSON_EXTRACT` with several paths work as in MySQL. `JSON_TABLE` is described
  under [statement forms](#statement-forms). Since 1.14.2 every JSON function
  takes the paths MySQL does: `[last]`, `[last-n]`, and where several values can
  be read `.*`, `[*]`, `[n to m]` and `**`; one of those where a single place is
  wanted is 3149. Not yet: `JSON_STORAGE_SIZE` and `JSON_SCHEMA_VALID`. JSON compares as in MySQL: two JSON values by
  value and type (`1` equals `1.0`, strings case-sensitively, null < number <
  string < object < array < boolean), which `ORDER BY`, `MIN`/`MAX`,
  `DISTINCT` and `GROUP BY` follow; and JSON against a non-JSON value in
  `=`, `<`, `<=>`, `IN` and the rest with that value converted to JSON
  (`doc->'$.name' = 'abc'` matches `"abc"`), joins and correlated
  subqueries included (since 1.13.30: `text_col = json_col` in a join
  returned no rows). `BETWEEN`, `CASE`, `GREATEST`
  and `LEAST` compare JSON as text, as MySQL does. The text `->>`,
  `JSON_UNQUOTE` and `JSON_TYPE` return is `utf8mb4_bin`, as in MySQL:
  `doc->>'$.name' = 'abc'` does not match `"ABC"`, and `ORDER BY`,
  `GROUP BY`, `DISTINCT`, `LIKE` and `MIN`/`MAX` on it are case- and
  accent-sensitive. A column's collation outranks it (`doc->>'$.name' =
  name_col` compares under the column's), and so does an explicit
  `COLLATE`. Since the text form does
  not record that a value was a date, `CAST(d AS JSON) = d` is 0 (MySQL: 1)
  and `JSON_TYPE` reports a DATE or DATETIME as `STRING` and a DECIMAL as
  `DOUBLE`. A BOOLEAN column is `true`/`false` in `JSON_ARRAY` and the
  other JSON constructors, where MySQL has `1`/`0` (it compares with JSON
  as a number, as in MySQL). An invalid-JSON message does not give the
  position.
- **No key on a JSON column** (since 1.13.30): `INDEX`, `UNIQUE` or
  `PRIMARY KEY` on a JSON column -- in `CREATE TABLE`, `CREATE INDEX`,
  `ALTER TABLE ... ADD`, `ADD COLUMN ... UNIQUE`, or `MODIFY`/`CHANGE` of an
  indexed column to JSON -- is refused with 3152, as in MySQL. An index on
  JSON an older ElyraSQL built is not used for lookups or ordering (its keys
  were the document's text, so `j = 1.0` missed `1`); a table with one still
  takes writes and ALTERs, and `DROP INDEX` removes it. Not yet: an index on
  an expression (`INDEX ((CAST(j->'$.a' AS UNSIGNED)))`), which MySQL uses
  for JSON paths, is refused with 1235.
- Vector search and `VEC_DISTANCE(...)` are ElyraSQL extensions (they mirror
  MySQL 9's vector direction but are not identical).
- **Integer storage is always 64-bit**, but the declared width and `UNSIGNED`
  are both enforced (since 1.9.1 and 1.8.0 respectively), so a value too wide
  for its column raises 1264 as in MySQL. Tables created by earlier versions
  have no width recorded and are not retroactively constrained — see
  [data types](sql/data-types.md#integer-widths-and-unsigned).
- **System variables.** `SET x`, `SET SESSION|LOCAL x`, `SET @@session.x`, `SET
  GLOBAL x` and `SET @@GLOBAL.x`, alone or in a list, with `DEFAULT`, an
  expression or a scalar subquery as the value (`SET sql_mode=(SELECT
  CONCAT(@@sql_mode, ',...'))`, which is how sqlx opens a connection). Since 1.13.42
  a list is checked before anything in it is set, and the errors
  are MySQL's: 1193 (unknown), 1238 (read-only), 1228 and 1229 (wrong scope),
  1231 and 1232 (wrong value), 1227 (`SET GLOBAL` without ADMIN). What a
  variable does decides what `SET` does:
    - `sql_mode`, `autocommit`, `foreign_key_checks`, `group_concat_max_len`,
      `max_sp_recursion_depth`, `cte_max_recursion_depth`,
      `transaction_isolation`, `transaction_read_only`, `max_error_count`,
      `sql_notes`, `block_encryption_mode` and `time_zone` are set and take effect.
    - Buffer sizes, optimizer settings, network timeouts, `unique_checks` and
      `information_schema_stats_expiry` are kept and shown, and change nothing.
    - The character set variables are taken; the connection stays `utf8mb4`,
      and that is what they show.
    - A variable that promises something ElyraSQL does not do is taken only
      with the value that holds already, and is 1235 otherwise:
      `sql_safe_updates`, `sql_select_limit`, `max_execution_time`,
      `sql_auto_is_null`, `sql_log_bin` and others. `wait_timeout` and
      `interactive_timeout` take 28800 or more, as no connection is closed for
      being idle.
    - Every other variable MySQL has is 1235, among them `max_connections`,
      `read_only`, `sync_binlog` and all of `innodb_*`: use the
      [configuration](configuration.md).

  A **global** value is what sessions that connect afterwards start from, and
  what `DEFAULT` means in a session. It lasts until the server stops, on that
  node only. `SET PERSIST` and `SET PERSIST_ONLY` are refused (1235), since
  nothing would keep the value; `RESET PERSIST` has nothing to do. On a
  read-only node `SET GLOBAL` is 1227. `SELECT @@x` of an unknown variable is
  NULL, where MySQL gives 1193.

  `time_zone` accepts UTC (`+00:00`, `SYSTEM`, `UTC`) and any numeric
  offset in `[+-]HH:MM` form within `±14:00` (#125): the local now-family
  (`NOW`, `CURRENT_TIMESTAMP`, `LOCALTIME`/`LOCALTIMESTAMP`, `CURDATE`, `CURTIME`)
  reads in the session zone, the `UTC_*` forms stay in UTC, and
  `FROM_UNIXTIME`/`UNIX_TIMESTAMP(dt)` interpret their value in the session zone
  (`UNIX_TIMESTAMP()` with no argument is an absolute instant). A named zone
  (`Europe/Oslo`) is refused, needing a zone table with DST rules a fixed offset
  cannot express; converting stored `TIMESTAMP` columns on read is tracked
  separately. `UTC_TIMESTAMP()`/`UTC_DATE()`/`UTC_TIME()` return the current UTC
  instant, and `CONVERT_TZ()` shifts by a fixed offset (`+HH:MM`, `SYSTEM`,
  `UTC`); a named zone returns NULL there, as MySQL does with no time-zone tables
  loaded. `||` follows MySQL: logical OR by default, string concatenation under
  `PIPES_AS_CONCAT`. In a view, a `CHECK`, a generated column, a `DEFAULT` and
  `CREATE TABLE ... AS SELECT` the meaning is fixed by the mode the statement
  ran in, and a view stores it as `OR` or `CONCAT()` (since 1.13.17; a view
  stored before then reads its `||` in the querying session's mode). `@@sql_mode` keeps the client's flag order rather than
  MySQL's canonical one. The default `sql_mode` is MySQL 8.4's:
  `ONLY_FULL_GROUP_BY`, `STRICT_TRANS_TABLES`, `NO_ZERO_IN_DATE`,
  `NO_ZERO_DATE`, `ERROR_FOR_DIVISION_BY_ZERO`, `NO_ENGINE_SUBSTITUTION`.
  A stored procedure or trigger runs under the `sql_mode` it was created
  with, as in MySQL, and the caller's mode comes back when it ends (after an
  error too, and after a `SET sql_mode` in the body). The recorded mode is
  in MySQL's spelling (upper case, MySQL's order) and is what `SHOW CREATE
  PROCEDURE|TRIGGER`, `SHOW TRIGGERS` and `information_schema.ROUTINES` /
  `TRIGGERS` show. One stored by ElyraSQL 1.13.34 or older has none and runs
  under that version's default, `STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION`.
  A materialized view refreshes under the mode it was created with (one
  from 1.13.34 or older under that default); an ordinary view is checked
  where it is read, under the reader's mode, as in MySQL.
  `ANSI` is recorded by its name alone, where
  MySQL records the modes it stands for too.
- **`ONLY_FULL_GROUP_BY`** (in the default `sql_mode`, as in MySQL 8.4) is
  enforced with MySQL's errors: 1055 (`Expression #N of SELECT list is not
  in GROUP BY clause and contains nonaggregated column 'db.t.b' which is not
  functionally dependent on columns in GROUP BY clause; ...`) for the select
  list, `ORDER BY` and a window's `PARTITION BY` / `ORDER BY`; 1140 in an
  aggregated query without `GROUP BY`; 3065 for `SELECT DISTINCT ... ORDER
  BY` a column not selected. Allowed: grouped columns and expressions (as a
  whole: `(a+1)*2` is refused for `GROUP BY a+1`, as in MySQL), aggregates,
  `ANY_VALUE()`, select-list aliases, constants, and columns functionally
  dependent on the grouped ones as MySQL finds them: a `PRIMARY KEY` or a
  `UNIQUE` key (NOT NULL, or compared in `WHERE` / `ON`) whose columns are
  determined; `x = y` and `x = <constant>` in `WHERE` and an inner join's
  `ON`, and in an outer join's `ON` toward the inner side once the outer
  columns it reads are determined; `USING` / `NATURAL`; generated columns;
  through a view, derived table or CTE (not a set operation or recursive),
  its keys, equalities and `GROUP BY` (a CTE's body seeing only the CTEs
  before it); on the inner side of an outer join, a constant from inside
  only once the join's outer columns are determined. `WITH ROLLUP` allows only the grouped
  columns. A correlated subquery's columns of the outer query are checked.
  The select list of an `IN` / `ANY` / `ALL` subquery without `HAVING`, the
  `ORDER BY` of an `IN` / `EXISTS` subquery and an `EXISTS` subquery without
  aggregates or `HAVING` are not checked, as in MySQL. A view is checked
  where it is used (not at `CREATE VIEW`), and only a CTE that is used. The
  checks run on every statement (`INSERT ... SELECT`, `CREATE TABLE ...
  SELECT`, subqueries of `UPDATE` / `DELETE`). `SET
  sql_mode` without the mode restores the loose behaviour. A prepared
  statement (`PREPARE`, `COM_STMT_PREPARE`) is checked when it is prepared,
  as in MySQL, under the sql_mode of then, with a `?` no constant (`WHERE b
  = ?` determines no `b`, `GROUP BY ?` groups by no column); it keeps that
  mode at `EXECUTE` and is checked again, under the mode of the `EXECUTE`,
  only when a table or view it reads was changed since, or a name it reads
  stands for another table or view (MySQL prepares it again then). Differences: a
  `@` variable, `NOW()` and the like are put into the statement as values
  before the check, so `WHERE b = @v` / `WHERE b = NOW()` make `b` constant,
  where MySQL refuses; MySQL also prepares a statement again when a
  parameter's type differs from the one it assumed (`GROUP BY ?` prepared
  without the mode and executed with an integer, after the mode was set, is
  1055 there), which ElyraSQL does not; where a
  relation's columns cannot be known before the query runs (an
  `information_schema` table) the query is taken.
- **`NOW()` is frozen per statement.** `NOW()`, `CURRENT_TIMESTAMP`,
  `LOCALTIME`/`LOCALTIMESTAMP`, `CURDATE`, `CURTIME` and the `UTC_*` forms return
  one instant captured at statement start -- so two reads agree and an `INSERT`
  with several of them is consistent, as in MySQL. The local forms carry the
  session offset (above); the `UTC_*` forms do not. `SYSDATE()` is the exception:
  it reads the clock when it runs. Since 1.13.38 this holds with a precision
  too (`NOW(6)`, `CURTIME(3)`, `DEFAULT CURRENT_TIMESTAMP(6)`): those read the
  clock for every row, and they, `SYSDATE()` and every `CURRENT_TIMESTAMP`
  column default ignored `time_zone`. The fraction is cut, not rounded, and a
  precision over 6 is error 1426.
- **One type for mixed arguments** (since 1.13.38): `COALESCE`, `IFNULL`,
  `IF`, `CASE`, `GREATEST` and `LEAST` have one result type whichever argument
  they return, by MySQL's rules, and every value is converted to it:
  `COALESCE(date, datetime)` is a DATETIME, `IFNULL(n, 'none')` text,
  `COALESCE(1, 2.50)` is `1.00`. Before, a value of another type than the
  column's first ended the connection. `GREATEST` and `LEAST` with a DATE or
  DATETIME among the arguments compare them as dates. Not yet: JSON mixed
  with another type is sent as LONG_BLOB, a YEAR mixed with an INT as LONG,
  and `NULLIF(date, x)` as VAR_STRING, each with the right value; and a table
  or view made from such a column may declare a wider type than MySQL
  (`text` for `varchar(20)`, `decimal(21,2)` for `decimal(12,2)`).
- **`AES_ENCRYPT` and `AES_DECRYPT`** (since 1.13.46) give MySQL's
  bytes, in the mode `block_encryption_mode` has: 128, 192 or 256 bits with
  `ecb` (the default), `cbc`, `cfb8`, `cfb128` or `ofb`. The init vector, the key
  derivations `hkdf` and `pbkdf2_hmac` and their checks are there as well (1582,
  1618, 1882, 3235, 3236, 3238). Setting a `cfb1` mode is 1235, and a
  `/*+ SET_VAR(block_encryption_mode = ...) */` hint, like every hint, is not
  read. As in MySQL, `ecb` without a key derivation is weak, and a key written
  in a statement is seen where the statement is: in `SHOW PROCESSLIST`, in logs
  and on replicas.
- **Large and small DOUBLEs** (since 1.13.38) are written as MySQL writes
  them, with an exponent from `1e15` up and below `1e-15` (`1e20`, not
  `100000000000000000000`), in results, `CONCAT` and `CAST(x AS CHAR)`.
- **Hex and bit literals** (since 1.13.40): `x'2A'`, `0x2A`,
  `b'101'` and `0b101` are binary strings, and numbers where MySQL reads one:
  in arithmetic and bit operations, as a condition, as a number argument of a
  function, cast to a number, compared with a numeric column or value (`WHERE
  i = 0x2A`; against a string or bytes it is bytes), and stored in a numeric
  column, a `DEFAULT` included. Bytes that are not written as such a literal
  -- a `VARBINARY` column, a parameter, `_binary x'2A'`, a user variable --
  are read as text by a number. More than eight bytes are no number: 0 with
  warning 1292. An introducer may stand before either (`_binary b'101'`,
  `_utf8mb4 x'41'`; before a bit literal since 1.13.43).
- **MySQL 8.4's built-in functions** (since 1.13.43) are there, with
  its results, NULLs, warnings and errors, but for these, which are 1235: the
  `GET_LOCK` family, `LOAD_FILE`,
  `EXTRACTVALUE`/`UPDATEXML`, `JSON_SCHEMA_VALID` and its report,
  `JSON_STORAGE_SIZE`/`JSON_STORAGE_FREE` (the size of MySQL's binary form),
  `WEIGHT_STRING`, `STATEMENT_DIGEST` and its text,
  `VALIDATE_PASSWORD_STRENGTH`, `ICU_VERSION`, `ROLES_GRAPHML`, `NAME_CONST`,
  the `GTID_*`, `*_POS_WAIT` and `PS_*` functions, spatial functions beyond
  those in [limitations](limitations.md), and `DEFAULT(col)` and `VALUES(col)`
  outside `ON DUPLICATE KEY UPDATE`.
  `FORMAT` knows the locales it can write and refuses another (1235).
  Functions that give another value each time or depend on the session are
  refused in a generated column (3763), a CHECK (3814) and, where MySQL does,
  a `DEFAULT` (3770).
  Differences: `COMPRESS` may give other bytes than MySQL's zlib, which each
  server reads; and a scalar subquery with `RAND()` or `UUID()` in it that
  reads a table and no outer row runs once, not for each row.
- **`RAND(n)`** (since 1.13.46) draws as MySQL does: a value for each
  row in the order the rows are read, by each `RAND(n)` of the text on its own,
  and `ORDER BY` sorts by the values shown. Differences: MySQL computes a
  column of a derived table anew at each place it is used (`SELECT * FROM
  (SELECT RAND(5) r FROM t) x WHERE r > 0.3` shows another `r` than it tested,
  and `UUID()` there is one value), ElyraSQL once for each row; and
  `GROUP_CONCAT(x ORDER BY RAND(5))` has another order.
- **User variables assigned in an expression**, `@n := @n + 1` (since
  1.13.46), in `SELECT`, its `WHERE`, `HAVING` and derived tables, in
  the values of `INSERT` and `UPDATE`, in prepared statements and stored
  programs. Rows are read in the order of the primary key, on one thread, and
  the columns are computed from left to right. With an `ORDER BY`, the numbers
  follow the sorted rows, and `(SELECT @n := 0) i` in a `FROM` is read first.
  As in MySQL, a variable read in the statement has the type it had when the
  statement started: one that was an integer reads 2.5 as 3, and is 1235
  where a function would read the text it was assigned. Without an `ORDER BY`
  MySQL may number the rows in the order of another index.
  1235 where MySQL's answer is by the plan it chooses, or ElyraSQL computes in
  another order: with `DISTINCT` or `GROUP BY`, beside a window function, in a
  subquery or an `IN` list, in an `ON`, in a `WHERE` with a subquery or of a
  join, in a join with `ORDER BY`, in an `ORDER BY` that is not one of the
  columns, in `ON DUPLICATE KEY UPDATE`, in the `WHERE` of an `UPDATE`, in a
  `DELETE`, in a common table expression read more than once, and for a string
  parameter assigned to a variable that holds a number. Compute it in a derived
  table there. A variable's name in quotes (``@`a b` ``) is not supported.
  MySQL's warning that such assignments are deprecated (1287) is not given.
- **The types of `CAST` and `CONVERT`** (since 1.13.46) are MySQL's:
  `CAST(x AS INT)`, `CONVERT(x, TEXT)` and `x::int` are 1064 at the type.
  Definitions stored by an older version (views, generated columns, `DEFAULT`s,
  `CHECK`s, triggers, routines) go on as they were, and `SHOW CREATE` and
  `information_schema` show them with MySQL's types, so that a dump can be read
  again. Differences: `PREPARE` in a stored program is not checked;
  `CHAR(n) ASCII`, `UNICODE` and `BINARY` are not known; and `TRY_CAST(x AS
  type)`, which MySQL does not have, is taken.
- **No variable in a definition** (since 1.13.46): a view
  (1351), and a `DEFAULT`, a generated column (3772) and a `CHECK` (3816). The
  variable's value was stored in it.
- **`SLEEP(n)` and `BENCHMARK(n, expr)`** (since 1.13.43) end at
  `KILL` and at `ELYRASQL_QUERY_TIMEOUT_MS`, also in rows already being sent.
  A killed `SELECT SLEEP(n)`, `DO SLEEP(n)` or `SET @a = SLEEP(n)` gives 1 and
  the statement succeeds; one over the rows of a table is 1317. Differences:
  MySQL also answers for a sleep over a table of one row found by its key,
  under `LIMIT 1`, in a scalar subquery and in `INSERT ... VALUES`, where
  ElyraSQL gives 1317. No more than 256 may sleep in the rows of tables at
  once.
- **Regular expressions** (`REGEXP`, `RLIKE`, `REGEXP_LIKE`, `REGEXP_INSTR`,
  `REGEXP_SUBSTR`, `REGEXP_REPLACE`) take MySQL's optional position,
  occurrence, return option and match type (since 1.13.43), and match
  by the collation of their arguments. A binary string with a text one is
  3995 and an empty pattern 3685, as in MySQL. Refused with 1235, as they
  could not run in linear time: look-around, back-references, and possessive
  and atomic groups.
- **Bit operators** (since 1.13.43) work as in MySQL: a DECIMAL or
  DOUBLE is rounded, a string read as an integer with 1292, an ENUM is its
  index, and two binary strings (`VARBINARY`, `_binary '…'`; not two bare hex
  literals) are combined byte by byte, 3513 when their lengths differ.
  `BIT_AND`, `BIT_OR` and `BIT_XOR` over binary strings are 1235.
- **Binary strings** (since 1.13.43) keep their bytes: `UPPER` and
  `LOWER` leave them, and `UNHEX`, `FROM_BASE64`, `CHAR`, `CONVERT(s USING
  binary)`, `COMPRESS` and `INET6_ATON` return them, so what they give is
  compared exactly. In a JSON document one is `base64:typeN:…`, as in MySQL
  (a `TINYBLOB` and a `BINARY(n)` as 15, where MySQL has 249 and 254); as a document,
  a path or a key it is refused with 3144.
- **Temporal literals.** `DATE '2024-01-15'`, `TIME '10:30:00'` and
  `TIMESTAMP '2024-01-15 10:30:00'` work as in MySQL (since 1.13.15), in every
  form MySQL takes: any punctuation between the parts (`DATE '2024/01/15'`),
  two-digit years (`'24-01-15'`), digits only (`'20240115'`, `TIME '103000'`),
  TIME's day prefix (`'1 10:30'`), and a fraction rounded to microseconds. An
  invalid one is error 1525 before the statement runs, as in MySQL. Not yet:
  a `TIMESTAMP` literal with a time zone offset (`'… 10:30:00+01:00'`) is
  refused with 1235 (use `CONVERT_TZ`), also in `{ts '…'}`.
  The ODBC forms `{d '…'}`, `{t '…'}` and `{ts '…'}` are the same literals
  (since 1.13.38), but, as in MySQL, one that is no valid date or
  time is the string itself, not an error; `{fn f()}` and any other
  `{name expr}` is `expr`. `{oj …}` around a join is the join (since 1.14.2).
- **`COLLATION()`, `CHARSET()` and `COERCIBILITY()`** (since
  1.13.35) answer from the argument's type, as in MySQL, for columns,
  literals, operators and functions. Differences: a column's collation is
  the one ElyraSQL compares by, so a `latin1` or `utf8mb4_general_ci` column
  answers `utf8mb4_0900_ai_ci`; `@@v` answers as the literal of its value;
  `SET NAMES`
  does not change the answer for a literal. Refused with 1235: a subquery, a
  window function, `MIN`, `MAX` and `GROUP_CONCAT` as (part of) the argument.
- **A function that does not exist** is MySQL's 1305, `FUNCTION elyra.f does
  not exist` (since 1.13.38). A function that MySQL has and ElyraSQL
  lacks is 1235, `the function F()`. Functions only ElyraSQL has (`NVL`,
  `MEDIAN`, the `VEC_*` functions) run, where MySQL answers 1305.
- **Fractional seconds** work as in MySQL for columns (since 1.13.15): a
  `DATETIME(n)`, `TIMESTAMP(n)` or `TIME(n)` -- and a plain `DATETIME`, which
  is n = 0 -- rounds what is written to it to n digits and sends exactly n
  (`2024-01-15 10:30:00.120` from a `DATETIME(3)`), with n in the result
  metadata, also through views, joins, derived tables and `MIN`/`MAX`; so do
  `CAST(x AS DATETIME(n))`, `TIME '10:30:00.25'`-style literals and, since
  1.13.38, `NOW(n)`, `IFNULL(b, …)` and the column read as text
  (`CONCAT(b, '')`, `CAST(b AS CHAR)`, `b LIKE '%.125'`). Not yet: a plain
  `TIME` column in a table created before 1.13.15 keeps a fraction written to it, since
  its declaration cannot tell `TIME` from `TIME(n)`. A `TIMESTAMP` column is
  sent with the DATETIME type code.
- **Dates and times as numbers** work as in MySQL (since 1.13.15): where a
  number is wanted, a DATE is `YYYYMMDD`, a DATETIME `YYYYMMDDHHMMSS` and a
  TIME `[-]HHMMSS` (a DECIMAL with a fraction of a second), so `d + 0`,
  `SUM(d)`, `CAST(d AS SIGNED)` and `d = 20240115` give MySQL's answers. A
  constant number compared with a DATE or DATETIME column is read as the date
  it writes (since 1.14.2), so that `d = 20240115` also holds for midnight of
  that day in a DATETIME column, and `d > 20240115` is what comes after it.
- **Date and time strings** are read as MySQL reads them (since 1.13.16) --
  in `CAST`, a date or time function's argument, a comparison, and a value
  written to a `DATE`, `DATETIME` or `TIME` column: any punctuation between
  the parts (`'2024/01/15'`, `'2024.1.5 10.30'`), two-digit years
  (`'24-01-15'` is 2024, `'70-01-15'` 1970), digits only (`'20240115'`,
  `'240115103000'`), a `T` before the time, and for a TIME `'103000'`,
  `'10:30'`, `'1 10:30:00'` and a datetime's time of day; numbers likewise
  (`20240115`, `103000`, `1030.5`). Text after the value (`'2024-01-15x'`)
  is dropped in a `SELECT` and refused by an `INSERT` or `UPDATE` with 1292,
  as in strict mode; a TIME beyond ±838:59:59 is clipped to it, or refused.
  Not yet: a time zone offset in a string (`'… 10:30:00+05:00'`) is dropped
  rather than applied; comparing a `DATE` column with text that is no date
  (`d = 'abc'`) finds nothing, where MySQL refuses it with 1525; and a
  `TIME` literal compared with text compares as a time, where MySQL compares
  the two as text.
- **`TIMESTAMP()`, `ADDTIME()`, `SUBTIME()` and `TIMEDIFF()`** work as in
  MySQL (since 1.13.17): `TIMESTAMP(x[, t])` is a DATETIME, `ADDTIME`/`SUBTIME`
  of a TIME a TIME, of a DATE or DATETIME a DATETIME, and of text or a number
  text (a time, or a datetime when the text is one), and `TIMEDIFF` a TIME,
  each with the digits of its most precise argument. Not yet: a text result used as a number
  (`ADDTIME('01:00:00', '1') + 0`) is the number its text starts with, where
  MySQL reads the time (10001); `TIMESTAMP(x, t)` of a date with a zero part
  (`'2024-00-00'`) is NULL, where MySQL computes one, and so is `TIMEDIFF`
  of two such datetimes (`'0000-00-00 01:00:00'`). A TIME as `TIMESTAMP`'s
  first argument takes the statement's date in the session time zone, as
  `CURDATE()` does (since 1.13.37; it was UTC's).
- **Dates and times are described as binary** (since 1.13.17): every DATE,
  DATETIME, TIMESTAMP and TIME column and expression is sent with the BINARY
  flag and the binary charset, as MySQL sends it, except `COALESCE`,
  `IFNULL`, `IF`, `NULLIF`, `CASE`, `GREATEST` and `LEAST` over one, which
  MySQL describes as utf8mb4 text without the flag. Not yet: a view's or
  derived table's date column keeps the binary charset, where MySQL sends
  utf8mb4.
- **`ORDER BY` and `LIMIT` in `DELETE` and `UPDATE`** (`DELETE` since 1.13.41;
  earlier versions ignored its `ORDER BY` and deleted the first rows found). A statement over several tables has neither: `DELETE` is 1064 and
  `UPDATE` 1235 (1221 in MySQL). `ORDER BY 1` is 1054, as there is no select
  list. An order other than the primary key's reads every row the `WHERE` lets
  through, with an index on the column too.
- **`RETURNING`** (since 1.13.20) on `INSERT`, `REPLACE`, `UPDATE` and
  `DELETE` is refused with 1064, as MySQL refuses it; ElyraSQL does not
  return rows from a write as MariaDB does.
- **Expressions over aggregates** (since 1.13.20) have MySQL's result
  types, signed and UNSIGNED: `COALESCE(MAX(n), 0)` is a BIGINT,
  `COUNT(*) + 1` a BIGINT, `COALESCE(MAX(u), 0)` over a BIGINT UNSIGNED a
  DECIMAL. An expression without aggregates has its type over no rows too
  (since 1.13.38; it was a VAR_STRING). A row
  comparison, `(a, b) = (1, 2)`, is not supported (1235).
- **Comparisons and other predicates** (since 1.13.21) are BIGINTs, sent as
  `LONGLONG` as MySQL sends them: `n = 5`, `NOT b`, `TRUE`, `x IS NULL`,
  `BETWEEN`, `IN`, `LIKE`, `EXISTS`, and `COALESCE`/`IF` over a BOOL, also
  over no rows and `NULL = 1`. A BOOL column itself, and `MIN`/`MAX` of one,
  stays a `TINY`. Not yet: a scalar subquery of a BOOL or TINYINT column,
  `(SELECT b FROM t)`, is a `LONGLONG` where MySQL sends `TINY`; a predicate
  under `GROUP BY` or `DISTINCT` is a `LONGLONG` where MySQL sends `LONG`.
- **Status flags** (since 1.13.24) in every OK and EOF packet are the
  session's, as MySQL sends them: `SERVER_STATUS_IN_TRANS` while a
  transaction is open, `SERVER_STATUS_IN_TRANS_READONLY` in a read-only one,
  and `SERVER_STATUS_AUTOCOMMIT` while autocommit is on -- also in the OK
  packets for `COM_PING`, `COM_INIT_DB`, `COM_RESET_CONNECTION` and the end
  of authentication, which had none, so a ping inside a transaction reports
  it open.
- **`COM_SET_OPTION`** (since 1.13.25) is answered with an EOF packet, or
  for a client with `CLIENT_DEPRECATE_EOF` the OK packet headed `0xFE` that
  stands for one, byte for byte as MySQL sends them, and turns
  multi-statements on (`0`) or off (`1`). Another option is MySQL's 1047,
  a payload under two bytes its 1835.
- **Other commands** (since 1.13.26) answer as MySQL 8.4's do, the
  connection kept: a command MySQL does not know or has removed
  (`COM_SLEEP`, `COM_CREATE_DB`, `COM_SHUTDOWN`, `COM_PROCESS_KILL`,
  `COM_TIME`, the replication commands, ...) is 1047 `Unknown command`;
  `COM_STATISTICS` is the one line `mysqladmin status` prints (no table
  cache, so its opens and open tables are 0); `COM_DEBUG` is an EOF packet
  for an administrator and 1227 for anyone else; `COM_STMT_RESET` drops the
  statement's long data and answers OK; `COM_STMT_FETCH` is 1421, no
  statement running with a cursor; and a statement command naming an
  unknown id is 1243, one too short for its fields 1835. Not yet:
  `COM_CLONE` is 1047 where MySQL without the clone plugin says 1524, and
  `COM_FIELD_LIST` answers an empty field list for any table.
- **TINYINT columns** (since 1.13.22) are sent as `TINY`, one byte wide over
  the binary protocol, as MySQL sends them: `TINYINT(1)` (Laravel's boolean)
  with length 1, `TINYINT` with 4 and `TINYINT UNSIGNED` with 3 and the
  UNSIGNED flag. So is `MIN`/`MAX` of one, and the column through a derived
  table, a view, a join and a `UNION` of TINYINTs; arithmetic over one,
  `COALESCE` and `IF` are BIGINTs, as in MySQL. They are still stored as
  64-bit integers.
- **SMALLINT, MEDIUMINT and INT columns** (since 1.13.23) are sent as
  `SHORT`, `INT24` and `LONG`, two, four and four bytes wide over the binary
  protocol, with MySQL's lengths (6, 9 and 11; one less unsigned; an explicit
  display width such as `INT(11)` as declared) and the UNSIGNED flag. `MIN`/
  `MAX` of one keeps its type, and a `UNION` of two is the wider: an INT and
  a SMALLINT are an INT, an INT and a BIGINT a BIGINT. A BIGINT, and
  arithmetic over any integer, is a `LONGLONG`. Not yet: a scalar subquery
  of such a column, `(SELECT i FROM t)`, is a `LONGLONG` where MySQL keeps
  the column's type, and a `UNION` of a signed and an unsigned INT is a
  DECIMAL where MySQL has a BIGINT.
- **`UNION`, `INTERSECT` and `EXCEPT` column types** (since 1.13.21) are
  aggregated from every branch as MySQL aggregates them, and every value is
  converted to them: a BOOL and an integer are a BIGINT, a signed and an
  unsigned integer a DECIMAL, an integer and a DECIMAL the DECIMAL with its
  scale (`5` is `5.00`), a DECIMAL and a DOUBLE a DOUBLE, mixed dates and
  times a DATETIME (a TIME on today's date), and a number or a date with
  text, or JSON with anything but JSON, text. A bare `NULL` branch does not
  count: `SELECT NULL UNION SELECT 5` is a BIGINT. A dedup compares the
  converted values, so `SELECT 1 UNION SELECT '1'` is one row. Branches of
  different widths are 1222. Not yet: JSON mixed with another type is sent
  as `VAR_STRING` where MySQL sends `BLOB`, as a `TEXT` column is.
- **`INSERT ... ON DUPLICATE KEY UPDATE`** runs row by row, each row against
  the rows as the statement left them. A row that collides on its primary key,
  or else on the first unique key it shares with another row, updates that row
  as an UPDATE would. Its generated columns are recomputed, BEFORE and AFTER
  UPDATE triggers fire, and NOT NULL, CHECK, its keys (1062) and foreign keys
  hold, with ON UPDATE actions for keys it changes. A new primary key moves
  the row. `LAST_INSERT_ID(expr)` in the assignments sets `LAST_INSERT_ID()`
  and the OK's insert id. Not yet:
  - an id AUTO_INCREMENT gave a row that then updated another is not reused
    by the next new row of the statement, as MySQL reuses it, so later rows'
    ids can be one or more higher;
  - outside an upsert, `LAST_INSERT_ID(expr)` returns `expr` but does not
    set `LAST_INSERT_ID()`.
- **The row alias of an upsert** (since 1.13.19): `INSERT ... VALUES (...)
  AS new [(c1, ...)] ON DUPLICATE KEY UPDATE c = new.c`, as MySQL 8.0.19 has
  it, besides `VALUES(c)`. The row has the inserted columns, under the
  column aliases if given. Not yet: the 1054 message is Elyra's
  (`unknown column: new.x`), not MySQL's wording.
- **Several statements in one query** (since 1.13.18) run one by one, each
  sending its own result flagged `SERVER_MORE_RESULTS_EXISTS`, as MySQL sends
  them; an error is the last result, and the statements after it do not run.
  A `CREATE PROCEDURE` or `TRIGGER` ends where its body does, and a
  statement may follow it; a `FUNCTION` or `EVENT` keeps every `;` after it.
  As in MySQL, only a client that asked for them may send several: one
  that set `CLIENT_MULTI_STATEMENTS` when it connected (the server offers it
  since 1.13.27), or turned them on with `COM_SET_OPTION` (since 1.13.25).
  For any other -- also one with only `CLIENT_MULTI_RESULTS` -- the query is
  MySQL's 1064 near the second statement, and none of it runs (since
  1.13.27); a trailing `;`, empty statement or comment is not a second
  statement. `COM_STMT_PREPARE` and SQL-level `PREPARE` of several
  statements are that 1064 too, whatever the client asked for (`PREPARE`
  since 1.13.28). A `;` inside a version comment that runs (`/*! ... */`,
  `/*!80000 ... */`) ends a statement as MySQL reads it, and `USE db` is a
  statement like any other, so `USE db; DROP TABLE t` is refused as a whole
  (both since 1.13.28). Not yet: with multi-statements on, a
  comment after the last `;` (`SELECT 1; -- c`) ends the results where MySQL
  sends one more, empty OK packet for it.
- **Outer joins over the binary protocol** (since 1.13.18): a column on the
  side of a LEFT, RIGHT or FULL JOIN that can be left without a row is
  described as nullable, as in MySQL. Not yet: key flags (`PRI_KEY`,
  `PART_KEY`) and `NO_DEFAULT_VALUE` differ from MySQL's in joins.
- **Columns are named as MySQL names them** (since 1.13.17): an unaliased
  select item by its text, a string literal by its value (`SELECT 'ok'` is
  `ok`), also when the expression was resolved before the query ran:
  `SELECT NOW()` is `NOW()`, `DATABASE()` is `DATABASE()`, `USER()` is
  `USER()`, `1 || 0` is `1 || 0`. The same holds for a derived table, a view
  (`information_schema.columns` and `SHOW COLUMNS` too), `CREATE TABLE ...
  AS SELECT` and a prepared statement. Since 1.14.2 the text is the query's
  own, with its spacing and case (`count( * )`).
- **A bare name in `ORDER BY`, `GROUP BY` and `HAVING`** is the select-list
  item MySQL takes (since 1.13.34): `SELECT 'c', c FROM t ORDER BY c` sorts
  by the literal named `c`, which leaves the rows as read, as MySQL does; it
  was refused as ambiguous. An item that is not a column (a literal or any
  other expression, aliased or not) wins as soon as it is met; two different
  columns by the name (`SELECT a AS c, c ... ORDER BY c`) are 1052, `Column
  'c' in order clause is ambiguous` (`group statement`, `having clause`), and
  the same column twice is one. `GROUP BY c` takes the FROM's column `c`
  when one relation has it (a table, a view, a CTE or a derived table, in a
  join too), even when no select-list item is that column (`SELECT 'c', c +
  1 AS c ... GROUP BY c`), and the select list's item when two relations or
  none have it. Inside an expression (`ORDER BY c + 0`, `GROUP BY c + 0`)
  the name is the FROM's column, 1052 when two relations have it, and the
  select list's item when none has. A `UNION` sorted by a name two of its
  columns share is 1052. Since 1.13.38 this holds beside a `*` too
  (`SELECT t.*, id + 1 AS id FROM t ORDER BY id` sorts by the item, `SELECT
  t.*, COUNT(*) AS id ... GROUP BY id` groups by the column, with MySQL's
  warning 1052), an alias can be part of an `ORDER BY` expression over a
  grouped join (`ORDER BY s / COUNT(*)`), `HAVING` reads a column behind its
  alias (`SELECT u.t_id AS tid ... GROUP BY tid HAVING u.t_id > 1`), and a
  subquery of `HAVING` over a table of the same name reads the outer query's
  column where MySQL does. `PREPARE` gives the errors (1052, 1054, 1056) of
  these names. Not yet: where the FROM's columns cannot be known before the
  query runs, only a column the select list names is taken for the table's,
  and a `*` over such a relation or a `USING` / `NATURAL` join keeps the old
  lookup; `ORDER BY s * -1` where `s` is a window function's alias over a
  join is 1054; `ORDER BY SUM(w)` of an alias `w` without grouping is 1054,
  where MySQL gives 3029; a name that is an outer table's at two levels of
  nesting inside a table of the same name is 1054; `HAVING (SELECT ... =
  t.x)` of a column `t.x` that is not grouped is taken, where MySQL gives
  1054.
- **Comparisons of rows** (since 1.13.38): `(a, b) = (1, 2)`, `<>`,
  `<`, `<=`, `>`, `>=` and `<=>`, `ROW(a, b)`, rows of rows, and a row
  against a subquery's (`(a, b) = (SELECT x, y ...)`, on either side; NULL
  for no row, 1242 for several), wherever an expression may stand, as in
  MySQL: column by column from the left, NULL where the column that decides
  is NULL, each by its own collation. `= ANY` / `= SOME` and `<> ALL` over a
  subquery are `IN` and `NOT IN`. Rows of different widths, and a row where
  a value belongs, are 1241, at `PREPARE` too. The equality of two rows is
  the equality of their columns to the planner: it uses an index or the
  primary key. An ordering, and a comparison with a subquery's row, reads no
  index, as in MySQL. `(SELECT a, b ...) IN (...)`, over a subquery or a
  list, is taken since 1.13.39. `> ANY`, `= ALL` and the other
  quantified comparisons of a row are 1241, as in MySQL.
- **`ANY`, `SOME` and `ALL`** (since 1.13.39; only `= ANY` and `<>
  ALL` were taken): `x > ANY (SELECT ...)`, `x >= ALL (SELECT ...)` and every
  other comparison, correlated or not, wherever an expression may stand. Of
  no values `ANY` is 0 and `ALL` 1, also for a NULL `x`; otherwise a NULL
  that could decide gives NULL. The subquery's values are held in memory,
  as an `IN`'s are (`ELYRASQL_IN_SUBQUERY_MAX`). Different on purpose:
  MySQL compares `<`, `>`, `<=` and `>=` with the subquery's `MIN` or `MAX`,
  which is not the answer for strings compared with a number (`9 > ANY
  (SELECT '10' UNION SELECT '8')` is 0 there, 1 here) or for a BIGINT
  UNSIGNED above the BIGINT range. A `LIMIT` in the subquery of `IN`, `ANY`
  or `ALL` is taken, where MySQL gives 1235. The subquery may be `TABLE t` or
  `VALUES ROW(...)`.
- **The collation of an expression** (since 1.13.40; of a
  value a subquery returns or reads from the outer row since 1.13.39) is
  decided as in MySQL, by coercibility: an explicit `COLLATE` outranks a
  column, a column a literal, and of equals `utf8mb4_bin` wins. `UPPER(b) =
  'a'`, `CONCAT(b, c)`, `IF(1, b, 'q')`, `CASE`, `COALESCE` and the like over a
  `utf8mb4_bin` column `b` compare, sort, group and join exactly, and a
  derived table's, a view's or a `CREATE TABLE ... AS SELECT`'s column keeps
  the collation of its expression. `REPLACE`, `INSERT`, `LPAD`, `RPAD`, `TRIM`,
  `SUBSTRING_INDEX` and `NULLIF` take that of their first argument, as in
  MySQL. A user variable has the collation of the string it was set from (since
  1.13.43): after `SET @u = 'A' COLLATE utf8mb4_bin`, `@u = 'a'` is
  false. Differences: a `latin1_bin`
  column is a `utf8mb4_bin` one; and two different explicit collations that
  meet inside one function, in a `UNION` or in the columns of a derived table
  are taken, where MySQL gives 1267.
- **A subquery as any operand** (since 1.13.43), correlated or not:
  of `LIKE`, `REGEXP`, `IN`, `BETWEEN`, `CASE`, arithmetic, a function or `SET
  @v = (SELECT ...)`. They were 1235.
- **`COUNT(DISTINCT a, b)`** (since 1.13.43) counts the rows whose
  values are all given. As a window it is 1235, as in MySQL.
  **`GROUP_CONCAT`** takes a position in `ORDER BY` as one of its own
  arguments, joins them all, warns with 1260 when it cuts and has the
  collation of its arguments. `SUM`, `AVG` and the `BIT_` aggregates warn with
  1292 of each string that is not a number, which a strict `INSERT ... SELECT`
  refuses.
- **`GROUP BY` a subquery** (since 1.13.38), correlated or not, by
  its alias, its position or written out (`SELECT (SELECT MAX(n) FROM u
  WHERE u.t_id = t.id) m, COUNT(*) FROM t GROUP BY m`), with `HAVING`,
  `ORDER BY`, `DISTINCT`, `WITH ROLLUP` and over a join. A subquery written
  again in the select list is not the grouped one to `ONLY_FULL_GROUP_BY`
  (1055), as in MySQL. A subquery of an outer aggregate (`GROUP BY (SELECT
  SUM(t.b))`) is 1056. Not yet: beside one, a subquery inside another
  expression that reads the group by a bare name (`(SELECT ... WHERE z.k =
  n) * 2`) is 1235; written `t.n` it works.
- **Column counts** (since 1.13.38): `INSERT ... SELECT` with
  another number of columns is 1136 whatever the query (a `UNION`, a CTE,
  `*`, a query of no row) and at `PREPARE`; a column named twice is 1110; a
  generated column in an `INSERT ... SELECT` is 3105. A column list of a
  view, a derived table or a CTE of another length is 1353, and `CREATE VIEW
  v (a, b)` takes a `*` and a `UNION`. A value given to a generated column by
  `INSERT ... VALUES` or `UPDATE` is 3105 since 1.14.2, where it was ignored;
  `DEFAULT` is taken there. Not yet: `CREATE TABLE t (a INT, b INT) AS
  SELECT` with another number of columns than it declares is 1235, where
  MySQL adds the query's columns by name; a recursive CTE with a list of
  another length is 1353, where MySQL gives 1054.
- **Window functions** (since 1.13.38) run over any FROM -- a
  derived table (a `UNION` too), a CTE, a view, a join, `information_schema`,
  none -- and give MySQL's values and column types. Over anything but one
  table, `COUNT(*) OVER ()` ran as `COUNT(*)` and gave one row, and
  `ROW_NUMBER()` was an unknown function. All of MySQL's are there:
  `ROW_NUMBER`, `RANK`, `DENSE_RANK`, `PERCENT_RANK`, `CUME_DIST`, `NTILE`,
  `LAG`, `LEAD`, `FIRST_VALUE`, `LAST_VALUE`, `NTH_VALUE` and, with `OVER`,
  `COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, `BIT_AND`, `BIT_OR`, `BIT_XOR`, the
  standard deviations and variances, `JSON_ARRAYAGG` and `JSON_OBJECTAGG`.
  A `RANGE` frame may have an `INTERVAL` distance over a `DATE`, `DATETIME`
  or `TIME`. What MySQL refuses is refused with its error: 3579-3596 for a
  window's definition and place, 1210 for `NTILE(0)`, 1235 for
  `COUNT(DISTINCT x) OVER ()`, `GROUP_CONCAT(x) OVER ()` and `IGNORE NULLS`.
  Without `ORDER BY` the rows come in the last window's sort, as MySQL's do.
  Differences: `GROUPS` frames, which MySQL refuses (1235), run; `NTH_VALUE(x,
  n) FROM FIRST` and `EXCLUDE` are syntax errors (MySQL runs the first and
  gives 1235 for the second); a second `ROW_NUMBER() OVER ()` written as the
  first has the first's numbers, where MySQL numbers the rows as another
  window has sorted them by then; one JSON window function makes 1 GiB at
  most; a frame over DOUBLEs that would take more than 200 million additions
  is summed in another order, which may change the last digits.
- **Window functions over a grouped query** (since 1.13.34) run over the
  groups, as in MySQL: `SELECT c, ROW_NUMBER() OVER (ORDER BY c) FROM t
  GROUP BY c` gives a row a group, numbered over them; it gave a row for each
  table row. An aggregate inside a window is the group's (`SUM(COUNT(*))
  OVER ()`, `RANK() OVER (ORDER BY SUM(n))`, `PARTITION BY COUNT(*)`, also
  without `GROUP BY`, where the whole result is one group); it was refused.
  This holds with `HAVING` (an alias in it too), `WITH ROLLUP` (`GROUPING()`
  in a window too), `DISTINCT`, joins, named windows, a `*` (`t.*`), an
  uncorrelated subquery in the select list or `ORDER BY`, and the query's
  `ORDER BY`, `LIMIT` and `OFFSET`. `HAVING c` reads the column `GROUP BY`
  takes when the select list's `c` is another item (`SELECT n AS c ...
  GROUP BY c HAVING c > 1`), as MySQL does. An aggregate inside an aggregate
  is 1111. Since 1.13.35, a window function in the `ORDER BY` of
  a grouped query (`ORDER BY ROW_NUMBER() OVER (...)`), a correlated
  subquery beside windows, in `HAVING` or `ORDER BY`, and a subquery inside
  `OVER (...)` run too (they were 1235), and so do a window beside a
  correlated subquery and a window or a correlated subquery only in `ORDER
  BY` without grouping. `GROUP BY c` and `HAVING c` over a view, a CTE or
  a derived table MySQL merges, where the select list's `c` is another
  plain column of it (`SELECT n AS c FROM (SELECT c, n FROM t) d GROUP BY
  c`), take the item, as MySQL does; over a derived table MySQL does not
  merge (`LIMIT`, `DISTINCT`), for an expression item and for a table's
  own column they take the FROM's column; `ONLY_FULL_GROUP_BY` takes the
  same item as grouped. `HAVING c` reads a grouped column the select list
  does not have. Not yet: `GROUP BY c` where `c` is a
  column of two relations of the FROM and a select-list alias is ambiguous
  (1105), where MySQL takes the alias; a view
  defined `ALGORITHM=TEMPTABLE` is read as merged; the result
  columns name no source table; without `ONLY_FULL_GROUP_BY`, a window over
  a non-aggregated column that is not grouped reads one row of the group.
- **An aggregate of the outer query inside a subquery** (since
  1.13.35) is computed over the outer query's groups, as in MySQL: `SELECT
  a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t GROUP BY a`, the
  same in `HAVING` and `ORDER BY`, and `SELECT (SELECT SUM(t.b)) FROM t`
  (one row). MySQL's rule: an aggregate whose columns are all the outer
  query's belongs to it (`SUM(t.b + u.x)` is the subquery's); one without
  columns (`COUNT(*)`) is the subquery's in its select list and the outer
  query's in its `WHERE`; such an aggregate makes the outer query
  aggregated (one group without `GROUP BY`), and in an implicit group over
  no rows the select list reads the subquery as NULL. An aggregate of a
  query that is not aggregated otherwise, only in its `ORDER BY`, is 3029.
  Where the outer query takes no aggregate (a subquery of its `WHERE` or
  `ON`), the aggregate is the subquery's, and 1111 where that takes none
  either (`WHERE EXISTS (SELECT 1 FROM u WHERE u.x < SUM(t.b))`), as in
  MySQL; an aggregate in a `WHERE` is 1111 too (it was 1105).
  A subquery of a grouped query also reads the group's columns (`u.k <
  t.k`). In a `WHERE` the aggregate is over the subquery's one row, as in
  MySQL (`WHERE b >= (SELECT AVG(t.b))`). Aggregates without `FROM`
  (`SELECT COUNT(*)`, `SELECT AVG(10)`) are over one row. Not yet: 1247 for a subquery's
  reference to an alias of an aggregate; `SUM((SELECT MAX(t.b)))` is 1235,
  where MySQL gives 1111; a non-aggregated column beside such an aggregate
  without `GROUP BY` (`SELECT id, (SELECT SUM(t.b)) FROM t`) is NULL, where
  MySQL without `ONLY_FULL_GROUP_BY` gives the first row's.
- **`LIMIT` operands** (since 1.13.35) are what MySQL's grammar
  takes: an unsigned integer literal (up to 18446744073709551615), a `?` of
  a prepared statement, or a routine's parameter or local variable. A user
  or system variable (`LIMIT @v`), an expression (`LIMIT 1+1`, `(2)`), a
  negative, decimal, string, hex, bit, float, `NULL` or `TRUE` literal is
  1064, `... near '@v' at line 1` as in MySQL (after ElyraSQL's `syntax
  error:` prefix), in every statement that has a `LIMIT`, at `PREPARE` (both
  protocols) and at `CREATE PROCEDURE`; a name outside a routine is 1327
  `Undeclared variable: n`. `EXECUTE` refuses a `LIMIT ?` value that is a
  string, a decimal or a float (1210) or negative (1690); NULL is 0. In a
  routine a NULL variable is 0 and a negative one is read as unsigned
  (`LIMIT n` with `n = -1` is every row), as in MySQL. Since
  1.13.39, a variable or parameter of a type that is no integer is 1064
  at `CREATE` (`The variable "n" has a non-integer based type near ...`); a
  routine an earlier version stored with one still runs. A `LIMIT ?` value of the binary
  protocol's `COM_STMT_EXECUTE` is taken as MySQL takes it there: a
  negative integer is 1690 and a float 1210, NULL is 0, a string is read by
  its leading integer (`'2abc'` is 2, `'abc'` 0, `'-1'` every row). The
  embedded API checks a client's text as a server does, a statement at a
  time; a text that defines a routine and then has another statement with
  `LIMIT name` is refused before any of it runs, where MySQL creates the
  routine first.
- **Select-list positions** (since 1.13.34): `GROUP BY 1` groups by the
  first item (a column, an alias's expression or any other expression), as
  MySQL does; it was read as the constant 1, so the query gave one group.
  A position is an unsigned integer literal, in parentheses or not (`(1)`,
  `01`); `GROUP BY -1`, `1.0`, `'1'` and `1+0` are constants, as in MySQL.
  A `*` counts as its columns (`SELECT *, COUNT(*) FROM t GROUP BY 2`,
  `SELECT * ... ORDER BY 2`, which did not sort). It works with names in the
  same list, `WITH ROLLUP`, `HAVING`, `DISTINCT`, joins, subqueries, derived
  tables, CTEs, views (which store the item, as MySQL's do), `UNION`
  branches, `INSERT ... SELECT` and `CREATE TABLE ... SELECT`. A position
  past the list is 1054, `Unknown column '3' in 'group statement'`
  (`'order clause'` for `ORDER BY 0`, `ORDER BY 3`, or past a `*`'s
  columns); one on an aggregate or a window function is 1056, `Can't group
  on 'COUNT(*)'`; one in a window's `PARTITION BY` or `ORDER BY` is 3592,
  which was a constant. A value is never a position, as in MySQL: a `@`
  variable, a prepared statement's parameter (on either protocol, from a
  plan or from the text) and a routine's variable there are values. Values
  put into a statement's text carry a mark (leading zeros) the parse takes
  off, so a query that itself writes a number with 24 leading zeros there
  is read as a value too. The mark is never shown: the process list, the
  audit and slow-query logs and a syntax error show the value as it is (a
  syntax error also drops such a run of zeros the query wrote itself). Not
  yet: a position at or after a `*` over a relation whose columns cannot be read before the query
  runs is 1235.
- **`--` starts a comment only before a space or a control character** (tab,
  newline, ...) or at the end (since 1.13.34), as in MySQL: `SELECT 1--1` is
  2 and `SELECT 1 -- 1` is 1. Every `--` was a comment, so `1--1` was `1`.
  This holds for statements, `?` placeholders (`?--?` is two), statements
  split from one query, procedure bodies and version comments; `--` in a
  string or a quoted name is text.
- **Compound interval units** (since 1.13.34): `SECOND_MICROSECOND`,
  `MINUTE_MICROSECOND`, `MINUTE_SECOND`, `HOUR_MICROSECOND`, `HOUR_SECOND`,
  `HOUR_MINUTE`, `DAY_MICROSECOND`, `DAY_SECOND`, `DAY_MINUTE`, `DAY_HOUR` and
  `YEAR_MONTH`, in `DATE_ADD`, `DATE_SUB`, `d + INTERVAL ...`, `d - INTERVAL
  ...` and `EXTRACT`. The value is read as MySQL reads it: a string or a
  number's text, a leading `-` for a negative interval, any non-digit between
  the numbers (`'1:30'`, `'1 30'`), missing leading numbers as 0 (`'5'
  MINUTE_SECOND` is five seconds), a microsecond part scaled to six digits
  (`'1.5' SECOND_MICROSECOND` is 1.5 s); too many numbers is NULL. A unit
  MySQL does not have (`CENTURY`) is now 1064, and `INTERVAL NULL DAY` is
  NULL; a value MySQL cannot read is NULL with warning 1441.
- **Intervals on a TIME, and interval values** (since 1.13.37): a TIME
  moved by a time unit (`HOUR` ... `MICROSECOND`, `HOUR_MINUTE`, ...) is a
  TIME, NULL with warning 1441 past ±838:59:59; by a date unit (`DAY`,
  `MONTH`, `DAY_HOUR`, ...) it is a DATETIME, today at that time. This holds
  for `+`/`-`, `DATE_ADD`, `DATE_SUB`, `ADDDATE`, `SUBDATE` and
  `TIMESTAMPADD`. A single unit reads its value as MySQL does: `SECOND` keeps
  a fraction (`1.5 SECOND`, `'1.6' SECOND`, `1.5e0 SECOND`), every other unit
  rounds a DECIMAL half away from zero (`1.5 DAY` is two days) and a DOUBLE
  to the nearest even, and reads text by its leading digits with warning
  1292. `ADDDATE(d, n)` and `TIMESTAMPADD` read `n` the same way, and a NULL
  `n` is NULL. The result has MySQL's type and fractional digits and is sent
  with exactly those (`DATE '2024-01-01' + INTERVAL 1000000 MICROSECOND` is
  `2024-01-01 00:00:01.000000`, a `DATETIME(6)`; `+ INTERVAL 1.5 SECOND` has
  one digit). A TIME read as a date (`EXTRACT(YEAR_MONTH ...)`, `YEAR()`,
  `DATE()`, `TO_DAYS()`, `DATE_FORMAT()`, `TIMESTAMPDIFF()`, ...) is today at
  that time; it was 1970-01-01. Today is `CURDATE()`'s date: the
  statement's, in the session time zone. `TIMESTAMPADD`/`TIMESTAMPDIFF` over a table
  work (the unit was read as a column, 1054), take MySQL's `SQL_TSI_` unit
  names, and refuse any other unit with 1064. Not yet: an interval on text
  (`'2024-01-01' + INTERVAL 1 DAY`) is typed DATE or DATETIME, where MySQL
  types it as text (the text sent is the same); a hex literal as an interval value (`INTERVAL
  0x10 DAY`) is 0; MySQL wraps a TIME plus a huge interval (`INTERVAL
  9223372036854775807 SECOND`) where this is NULL with warning 1441.
- **`YEAR` columns** work as in MySQL (since 1.13.16): a number 1-69 is
  2001-2069 and 70-99 1970-1999, `0` is 0000 but `'0'` and `'00'` are 2000, a
  fraction rounds (`'1999.5'` is 2000), a date gives its year; 1900, 2156 and
  -1 are refused with 1264, `'abc'` with 1366 and `'2024x'` with 1265 (stored
  as MySQL stores them in non-strict mode or with `IGNORE`). `YEAR(4)` is
  `YEAR`, and any other width is 1818. The column is sent with the YEAR type
  code, `UNSIGNED ZEROFILL`, four digits wide (`0000`); `YEAR(d)`, `CAST(x AS
  YEAR)` and `MIN`/`MAX` of a YEAR are YEARs too, sent as they are, as in
  MySQL. Not yet: a YEAR column compared with a two-digit number or text
  (`y = 24`, `y = '24'`) compares with 24 itself, where MySQL reads it as
  2024; a YEAR of 0 as text (`CONCAT(y, '')`) is `0`, not `0000`; and
  `COALESCE` and `CASE` over a YEAR are integers, not YEARs. A `UNION` of a
  YEAR with something else is not a YEAR (since 1.13.32).
- **Integer columns hold only their range** (since 1.13.32): a `TINYINT`,
  `SMALLINT`, `MEDIUMINT` or `INT` declared in `CREATE TABLE ... AS SELECT`
  refuses a value outside it with 1264, a DEFAULT outside it is 1067 (in
  `CREATE TABLE`, `ADD COLUMN`, `MODIFY` and `ALTER COLUMN ... SET DEFAULT`),
  and `MODIFY` to a narrower type refuses a row outside it with 1264 in any
  mode. Outside strict mode an INSERT or UPDATE stores the nearest bound (127
  for a TINYINT) with warning 1264, as MySQL does (since 1.13.34); `CREATE
  TABLE ... AS SELECT` and `MODIFY` still refuse it there.
- **`BINARY(n)` holds n bytes** (since 1.13.33): a shorter value is padded
  with `0x00` bytes, as MySQL stores it, on INSERT, UPDATE, upsert, a
  DEFAULT, `CREATE TABLE ... AS SELECT` and `ALTER ... MODIFY`, so `X'61'` in a
  `BINARY(4)` is `X'61000000'`, equal to it, one key with it, and four bytes
  long. `CAST(x AS BINARY(n))` is n bytes, cut or padded. A longer value is
  1406 in strict mode, for `BINARY` and `VARBINARY` by bytes (trailing spaces
  count); `INSERT IGNORE` cuts it.
- **A string too long for its column** (since 1.13.34) is 1406 in strict
  mode and cut to the column outside it or with `IGNORE`, as MySQL stores
  it: characters for `CHAR` and `VARCHAR`, bytes for `BINARY`, `VARBINARY`,
  the BLOB family, `TINYTEXT`, `MEDIUMTEXT` and `LONGTEXT` (at a character
  boundary, so 200 `é` in a `TINYTEXT` keep 127). Trailing spaces cut off a character string
  are not an error in strict mode (`'abc  '` in a `VARCHAR(3)` is `'abc'`);
  a binary string's are. It holds for every row of an INSERT, INSERT ...
  SELECT, UPDATE (multi-table too), `ON DUPLICATE KEY UPDATE`, REPLACE,
  `CREATE TABLE ... SELECT` and `ALTER ... MODIFY`, with MySQL's warning
  1265, or note 1265 for spaces cut off a `VARCHAR` or a TEXT (none for a
  `CHAR`). Not yet: a `CHAR` keeps
  trailing spaces that fit (`'ab '` in a `CHAR(3)` reads back `'ab '`, where
  MySQL strips them); a BLOB column from before 1.13.34, declared as plain
  `blob` whatever its size, has no limit; and a `text` column from a table
  created before the TEXT limit has none either (see below).
- **A `TEXT` holds 65,535 bytes** (since 1.13.35), by the rules above: 1406 in
  strict mode, cut at a character boundary with warning 1265 outside it.
  `TEXT(n)` is the smallest TEXT type that holds `n` characters -- four bytes
  each in utf8mb4, one with `CHARACTER SET latin1` or `ascii` -- so
  `TEXT(63)` is a `TINYTEXT` and `TEXT(64)` a `TEXT`. A `text` column of a
  table created before this release keeps holding values of any length:
  ElyraSQL declared spatial columns, ENUM and SET (before 1.13.34) and some
  `CREATE TABLE ... SELECT` columns `text` as well, and a geometry's WKT can
  be longer than a TEXT holds. Such a column is still `text` in `SHOW
  COLUMNS` and `information_schema`, but `LONGTEXT` in `SHOW CREATE TABLE`,
  so a dump (mysqldump too) restores its long rows. `ALTER TABLE ... MODIFY
  c TEXT` gives it the limit. A table without stored declarations (from
  before ElyraSQL stored them, or from `CREATE TABLE ... SELECT` before
  1.13.35) has no length limit on any column, and `MODIFY c TEXT` there
  leaves its rows as they are. Not yet: `TEXT(n)`
  past 4294967295 is 1064, where MySQL gives 1439; `TEXT(n) CHARACTER SET
  binary` is a TEXT type, where MySQL makes it a BLOB type.
- **Spatial columns** (since 1.13.35) are stored as WKT text but declared as
  MySQL declares them: `point`, `geometry`, `linestring`, `polygon`,
  `multipoint`, `multilinestring`, `multipolygon`, and `geomcollection` for
  `GEOMETRYCOLLECTION` and `GEOMCOLLECTION`, with no length or character set.
  A spatial column of a table created before is still shown as `text`.
- **`CREATE TABLE ... SELECT` column types** (since 1.13.35): a column taken
  as it is from a stored table, named or through `*`, keeps that column's
  declaration and its limits (`varchar(5)`, `longtext`, `int`,
  `datetime(3)`, `point`, `enum(...)`), as in MySQL. Rows are copied as
  they are, a value an earlier release stored past its declaration too.
  Not yet: an expression
  (`CONCAT(a, 'x')`, `1 + 1`), a column of a view, a derived table or a
  `UNION` is declared by its storage type (`text`, `bigint`), where MySQL
  gives `varchar(6)`, `int`; the new columns are all nullable without a
  default (MySQL keeps `NOT NULL` and the default of a copied column); and
  a copied ENUM or SET column does not check membership.
- **`information_schema.columns`** has MySQL's 22 columns in MySQL's order
  (since 1.13.34), `CHARACTER_OCTET_LENGTH` among them: four bytes a
  character for `CHAR`, `VARCHAR`, `ENUM` and `SET` (every character column
  is utf8mb4), the byte limit for binary strings and the TEXT and BLOB
  families, NULL for other types. Not yet: a column declared with another
  character set (`latin1`, `ascii`) is reported as utf8mb4, and a `FLOAT`
  column created up to 1.13.39 as `double`.
- **One database, under any name.** Every table lives in one database. A
  connection selects it as `elyra`, or under its own name (`USE app_test`, or the
  database named at connect, such as Laravel's `DB_DATABASE`), and `DATABASE()`,
  `SHOW DATABASES` and `information_schema.tables.table_schema` then report that
  name -- an alias, not a separate namespace: two connections using different
  names see the same tables. `CREATE DATABASE`/`SCHEMA` is refused unless written
  with `IF NOT EXISTS`; see the note under *Laravel / Eloquent* above.
  `DROP DATABASE` refuses the connection's own name and `elyra`, which would drop
  every table; any other name holds nothing, so it is MySQL's 1008 *database
  doesn't exist* (a no-op with `IF EXISTS`).
- **Isolation levels:** `SET TRANSACTION ISOLATION LEVEL ...` is accepted for all
  four standard levels, but only two engines exist — `SERIALIZABLE` (opt-in) and
  **snapshot** isolation, which backs everything else. Snapshot is *at least as
  strong* as `READ UNCOMMITTED`, `READ COMMITTED`, and `REPEATABLE READ` (no dirty
  reads, repeatable reads, no phantoms within a transaction), so a client that
  asks for `READ COMMITTED` gets more isolation, never less. The one behavioural
  difference: a long transaction under snapshot does **not** see other
  transactions' commits mid-flight (it reads a consistent snapshot from `BEGIN`),
  whereas true `READ COMMITTED` would. `@@transaction_isolation` reports
  `REPEATABLE-READ` (MySQL's default), which is what most ORMs expect.
- **Read-only transactions** work as in MySQL. `START TRANSACTION READ ONLY`
  (with or without `WITH CONSISTENT SNAPSHOT`), `SET TRANSACTION READ ONLY` for
  the next transaction, and `SET SESSION TRANSACTION READ ONLY` or
  `@@transaction_read_only = 1` for the session refuse every write -- `INSERT`,
  `UPDATE`, `DELETE`, `REPLACE`, `SELECT ... FOR UPDATE`, temporary tables --
  with error 1792 *Cannot execute statement in a READ ONLY transaction*, before
  it runs. DDL in a read-only transaction commits it first (see below), so only
  a read-only session refuses DDL, as in MySQL. `SELECT ... FOR SHARE` is allowed. `READ WRITE`
  and the combined form (`SET SESSION TRANSACTION ISOLATION LEVEL READ
  COMMITTED, READ ONLY`) are accepted, and an unscoped `SET TRANSACTION` inside
  an open transaction is refused with 1568, as MySQL does.
- **Implicit commit, as in MySQL.** DDL (`CREATE`, `ALTER`, `DROP`, `RENAME`,
  `TRUNCATE`, indexes, views, triggers, procedures), account statements
  (`CREATE USER`, `GRANT`, `REVOKE`, `SET DEFAULT ROLE`, ...; not `SET ROLE`), `LOCK TABLES`, `FLUSH`, `ANALYZE TABLE` and a
  new `BEGIN`/`START TRANSACTION` commit the open transaction before they run --
  also when the statement then fails. A `ROLLBACK` afterwards no longer undoes
  the writes made before the DDL. Temporary tables do not commit, and neither
  does `REFRESH MATERIALIZED VIEW`, ElyraSQL's own statement, which rewrites a
  table's rows inside the transaction like the DML it amounts to.
- **Temporary tables, as in MySQL.** `CREATE TEMPORARY TABLE` (also `... AS
  SELECT` and `... LIKE`) makes a table only its connection sees. Another
  connection can have its own under the same name. It hides a table of the
  same name for that connection, and `DROP TABLE` drops the temporary one
  first. `DROP TEMPORARY TABLE` drops only temporary tables. It is dropped
  when the connection ends or is reset (`COM_RESET_CONNECTION`,
  `COM_CHANGE_USER`), and a start after a crash drops any that were left.
  `SHOW TABLES` and `information_schema` do not list it, `SHOW CREATE TABLE`
  shows `CREATE TEMPORARY TABLE`, and its rows roll back with the
  transaction. As in MySQL:
  - a view over one is 1352, a trigger on one 1361, a foreign key on one 1215
    and to one 1824;
  - `RENAME TABLE` does not see it (1146), but `ALTER TABLE ... RENAME TO`
    renames it.

  Two differences:
  - A temporary table created in a transaction that is rolled back is gone
    afterwards; MySQL keeps it, empty.
  - A table name starting with `elyra$tmp$` is refused with 1103: ElyraSQL
    stores temporary tables under such names.
- `DROP TABLE` of a table that does not exist is 1051 (*Unknown table
  'db.t'*, naming every missing one), as in MySQL, and drops none of the
  others. It was 1146.
- **A table that another table's foreign key refers to is not dropped or
  truncated**, since 1.13.44: 3730 for `DROP TABLE`, 1701 for
  `TRUNCATE`, as in MySQL. Drop the referring tables first or in the same
  statement, or `SET foreign_key_checks = 0`. With the parent gone, an insert
  into the child is 1452. The check is made when the statement starts: a child
  table created in another session at that moment is not seen.
- **A foreign key is checked where it is defined**, since 1.13.46, as
  in MySQL: the table (1824, unless `foreign_key_checks` is off) and the
  columns (3734, 1072) it names exist, as many on each side (1239), the
  referenced ones are a primary or unique key (6125) and each pair has one type
  and collation (3780). Then `ALTER TABLE` and `DROP INDEX` take nothing the
  key needs: 1553 for its index or the key it refers to, 1828 and 1829 for its
  columns, 1832 and 1833 for a change of type or a shorter length, 3780 for
  another type. A key made by an earlier version that breaks these stays, and
  its table can be altered; MySQL would refuse any `ALTER TABLE` there.
  Differences: a column of another character set (`latin1`) is compared as
  utf8mb4, and a rename that also changes the type is 1832 or 1833 (MySQL:
  1846).
- **`ALTER TABLE t ORDER BY a, b DESC`**, since 1.13.46: the rows are
  stored in that order, and a query without `ORDER BY` gives them in it. A
  table with a primary key, or a unique key without NULL, is left as it is,
  with warning 1105. It is the statement's last clause.
- `SHOW` and `information_schema` cover what GUI tools and drivers need to
  connect and browse (`tables`, `columns`, `engines`, `schemata`, `views`,
  `routines`, `triggers`, `events`, `statistics`, `partitions`), and what
  `mysqldump` reads to dump a database (`SHOW CREATE TABLE|VIEW|TRIGGER|PROCEDURE`,
  `SHOW TRIGGERS`, `SHOW PROCEDURE STATUS`, `files`, `column_statistics`); it is
  not the complete MySQL catalog.

See [Limitations](limitations.md) for the full picture.

!!! note "Prepared-statement caveat"
    Binary (native) prepared statements work, but by default `PREPARE` reports
    only the parameters, not the result columns: those arrive with each
    `EXECUTE`. That is what `libmysqlclient`-based clients expect. A driver that
    resolves result columns by name from the prepare response (sqlx, for one)
    needs `ELYRASQL_STMT_DESCRIBE=on`, which describes them for a single
    `SELECT`, joins included -- not for a `USING`/`NATURAL` join or a set
    operation, which still report none. For the widest compatibility, prefer
    client-side (emulated) prepared statements — `PDO::ATTR_EMULATE_PREPARES =>
    true`, or the driver equivalent. PyMySQL binds client-side and is
    unaffected.

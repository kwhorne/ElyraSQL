# Changelog

All notable changes to ElyraSQL are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/), and this project adheres to
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- **The embedded guide shows how to use the engine from Python**, through the C
  library and `ctypes`, with nothing to install.
- **A `LATERAL` derived table reads the tables before it in the `FROM`**, as in
  `FROM t, LATERAL (SELECT ... WHERE u.a = t.a ORDER BY ... LIMIT 2) x`, also
  with `JOIN` and `LEFT JOIN`. Their columns were unknown (1054).
- **`UPDATE t SET c = DEFAULT`**, also over a join and in `ON DUPLICATE KEY
  UPDATE`, and `DEFAULT(c)` there and in `INSERT ... VALUES`. `DEFAULT` was
  read as the name of a column (1054).
- **`DELETE LOW_PRIORITY`, `QUICK` and `IGNORE`**, which were read as tables
  (1109). `DELETE IGNORE` leaves out the rows that a foreign key refers to, with
  a warning for each.
- **A correlated subquery in an aggregate**, such as `SUM(CASE WHEN EXISTS
  (SELECT ... WHERE s.k = t.k) THEN 1 ELSE 0 END)`, over one table or a join. It
  was 1235.
- **`INSERT INTO t VALUE (...)`** and ODBC's `{OJ a LEFT JOIN b ON ...}`.
- **Writing through views.** `INSERT`, `REPLACE`, `UPDATE` and `DELETE` write
  through a view over one table, or over another such view, as in MySQL (it was
  1146): with the view's column names, its `WHERE`, aliases, `ORDER BY` and
  `LIMIT`, `INSERT ... SELECT`, `ON DUPLICATE KEY UPDATE` and prepared
  statements. What cannot be written gives MySQL's 1288, 1348, 1395, 1423,
  1443, 1471 or 3059. The rights of the view's definer apply to the table, or
  the caller's for `SQL SECURITY INVOKER`. Not yet: writing one table of a join
  view (1235).
- **`WITH [CASCADED | LOCAL] CHECK OPTION`** is kept, enforced (1369) and shown
  by `SHOW CREATE VIEW`; `information_schema.VIEWS` has the real
  `CHECK_OPTION` and `IS_UPDATABLE`.
- **`ALTER VIEW`**, with `ALGORITHM`, `DEFINER` and `SQL SECURITY`. A view's
  `ALGORITHM` is kept and shown.
- **Partitions of an existing table**: `ALTER TABLE ... PARTITION BY`, `REMOVE
  PARTITIONING` and `ADD`, `REORGANIZE`, `COALESCE`, `REBUILD`, `ANALYZE`,
  `CHECK`, `OPTIMIZE` and `REPAIR PARTITION`. Partitions over several columns
  can be selected, truncated and dropped.
- **`ALTER TABLE ... DROP PRIMARY KEY`**, also together with `ADD PRIMARY KEY`,
  `ADD FULLTEXT`, and `RENAME INDEX` beside other clauses.
- **`CHECK ... [NOT] ENFORCED`**, and `ALTER TABLE ... ALTER CHECK c [NOT]
  ENFORCED`. An older version that opens the file enforces them all.
- **`ALTER INDEX ... VISIBLE | INVISIBLE`** is kept and shown. It changes no
  answer: an invisible index is still used.
- **`CREATE TABLE (columns, keys) [IGNORE | REPLACE] SELECT`.**
- The types `NCHAR`, `NVARCHAR`, `NATIONAL ...` and `CHARACTER VARYING`, `DROP
  INDEX ... ALGORITHM= LOCK=`, and all of MySQL's columns in
  `information_schema.STATISTICS`.
- **JSON paths with `[last]`, `[last-n]`, `[n to m]`, `[*]`, `.*` and `**`** in
  every JSON function; they were 3143 outside `JSON_TABLE`. Where one place is
  wanted, as in `JSON_SET`, a path to several is 3149.
- **`COMMIT` and `ROLLBACK AND CHAIN`** start the next transaction. The words
  were ignored, so that what followed was committed by itself.
- **Statements that tools send**: `SHOW DATABASES LIKE` and `WHERE`, `SHOW OPEN
  TABLES`, `SHOW PROFILES`, `SET CHARACTER SET`, `DESC t c`, `EXPLAIN
  FORMAT=TRADITIONAL`, and more forms of `SHOW` and `FLUSH`.

### Changed

- **A column without an alias is named by the query's own text**, as in MySQL:
  `SELECT count( * )` is `count( * )`, where it was `COUNT(*)`.
- **`CREATE OR REPLACE VIEW` over a table is 1347**, as in MySQL. It was 1050.
- **A value for a generated column is an error**, 3105 as in MySQL, in `INSERT
  ... VALUES` and `UPDATE`. It was ignored. `DEFAULT` is still taken.
- **Invalid JSON written to a JSON column is 3140**, with what is wrong and
  where, as in MySQL. It was 1366.

### Fixed

- **A row that belongs to no partition is 1526.** It was stored, where no
  `PARTITION (p)` found it. A primary or unique key without all the
  partitioning columns is 1503. Tables that have such rows or keys keep them.
- **`CREATE TABLE ... LIKE` keeps the partitioning.**
- **`DROP INDEX` of an `AUTO_INCREMENT` column's only key is 1075.**
- **`a = 1 || a = 2` was read as `a = (1 || a) = 2`** and found no rows, in
  `SELECT`, `UPDATE` and `DELETE` alike. `||` now binds as loosely as `OR`, as
  in MySQL, unless `PIPES_AS_CONCAT` is set. `a && b` was a syntax error.
- **A DATETIME column compared with a number such as `20240229`** was compared
  with that number, which is less than any date: `d = 20240229` found nothing,
  and `d > 20240229` every row, in `DELETE` too. The number is read as a date.
- **`JSON_SET` and the other functions that change a document** read a value
  that is no array as an array of itself: `JSON_SET('1', '$[1]', 2)` is `[1,
  2]`, where nothing changed. `JSON_REMOVE(doc, '$')` is 3153.
- **`EXCEPT ALL` and `INTERSECT ALL` count the copies of a row.** `EXCEPT ALL`
  removed every copy of a row that was on the right once, and `INTERSECT ALL`
  kept every copy. Each row on the right now stands for one on the left.
- **A delete that fires triggers, in a table that refers to itself with `ON
  DELETE SET NULL`**, left an index entry behind for a row whose reference it
  had set to NULL before deleting it.

## [1.14.1] - 2026-12-28

A cluster whose nodes listen on `0.0.0.0` can lose its leader and keep taking
writes. This is the only change to the server since 1.14.0. A 1.14.0 database
opens as it is; one from 1.13 is converted, as 1.14.0 does.

### Fixed

- **A cluster whose nodes listen on `0.0.0.0` survives a change of leader.** With
  `--control-listen 0.0.0.0:4501`, as the guide showed, the leader told the other
  nodes that it could be reached at `0.0.0.0`, and they replaced the address they
  had for it. Once another node led, the old leader got no more writes, and one
  more failure stopped the cluster. With the same port on every node, as is usual
  in containers, `0.0.0.0` led each node back to itself: it counted its own vote
  twice, two nodes could be elected at once, and the cluster took no writes after
  the first change of leader. Nodes on one machine, or with a name or an IP
  address in `--control-listen`, were not affected. Upgrade every node: one of an
  earlier version still replaces the address.
- **A cluster node no longer answers its own votes**, whatever its `--peer`
  addresses lead to, so it cannot be elected without a majority.

### Added

- **A cluster node logs a peer it cannot reach**, with the address and the
  reason, after 3 seconds and then every minute. Nothing was logged before.

## [1.14.0] - 2026-12-27

Two more collations compare text as MySQL does, reads no longer wait for a large
commit, and the storage library is upgraded. **The database file is converted the
first time 1.14.0 opens it, so take a backup with the old version first**, and
upgrade replicas before their primary.

### Added

- **The collation `utf8mb4_0900_as_ci`**, which tells accents apart but not case,
  as in MySQL: `'blå' = 'BLÅ'`, `'blå' <> 'bla'`. It was accepted and treated as
  the accent-insensitive default, so `bla` and `blå` could not both be in a
  unique key -- an import lost every row of the `INSERT` that held them -- and
  `WHERE name = 'blå'` found `bla` too.
- **The collation `utf8mb4_unicode_ci`**, the default of Laravel, as in MySQL:
  `ø`, `æ`, `đ` and `ł` are letters of their own, and spaces at the end do not
  count. It too was treated as `utf8mb4_0900_ai_ci`, so `Bo` and `Bø` could not
  both be in a unique key, and a search for one found the other. Two different
  emoji are not equal, which they are in MySQL.
- Tables created from now on have these collations. **Columns created by an older
  version keep comparing as `utf8mb4_0900_ai_ci` until they are altered**; see
  [Installation](docs/installation.md).
- **`CONVERT TO CHARACTER SET` and `MODIFY ... COLLATE` change text in a primary
  key too**, and move the rows to their new keys. They were refused with 1235, and
  so were the tables with a foreign key to such a column. As in MySQL, a
  primary-key column that `MODIFY` redefines without a collation takes the
  table's; it used to keep its own.
- **Upgrade replicas before the primary, and every node of a cluster before
  running migrations.** 1.13.52 and older cannot read a table that has one of
  these two collations from a newer version: queries of it fail with 1146 there
  until that server is upgraded.

### Changed

- **The database file is converted the first time this version opens it.** The
  storage library, redb, is 5.0 (from 2.6), which reads a newer file format.
  The conversion is automatic and in place, does not touch the rows, and
  usually takes less than a second; interrupted, also by a power cut, it starts
  over at the next open. **Take a backup first: 1.13.52 and older cannot be
  relied on to open the file afterwards**, nor a backup this version makes. See
  [Installation](docs/installation.md).
- Building from source requires Rust 1.90 (from 1.88).
- The libraries behind `AES_ENCRYPT()`, `AES_DECRYPT()` and the hash functions
  are upgraded. What they return is the same.
- **TLS prefers the key exchange P-384** over X25519, where the client has both:
  rustls is 0.23.49, which ranks it as the stronger one. A new TLS connection
  takes about 1 ms longer (0.9 ms to 2.0 ms on one machine), plus a network round
  trip for clients that guess X25519. Connections already open, and those
  without TLS, are not affected.
- `ureq`, which makes the requests of `ai_embed()`, is 3.6.0.

### Fixed

- `SHOW COLLATION` says `NO PAD` for the `utf8mb4_0900` collations.
- `LIKE ... ESCAPE 'x'` no longer takes `X` for the escape character.
- **Statements that read several rows no longer wait while a large write is
  committed.** Such a read waited for the commit to write its pages out: 0.3 to
  0.6 seconds for an `UPDATE` of 1.2 million rows, now a few milliseconds.
  `INSERT ... SELECT`, and large `UPDATE`s and `DELETE`s, are also faster.

## [1.13.53] - 2026-12-28

A cluster whose nodes listen on `0.0.0.0` can lose its leader and keep taking
writes. This is the only change to the server since 1.13.52, and upgrading needs
no changes. 1.14.1 has the same fix.

### Fixed

- **A cluster whose nodes listen on `0.0.0.0` survives a change of leader.** With
  `--control-listen 0.0.0.0:4501`, as the guide showed, the leader told the other
  nodes that it could be reached at `0.0.0.0`, and they replaced the address they
  had for it. Once another node led, the old leader got no more writes, and one
  more failure stopped the cluster. With the same port on every node, as is usual
  in containers, `0.0.0.0` led each node back to itself: it counted its own vote
  twice, two nodes could be elected at once, and the cluster took no writes after
  the first change of leader. Nodes on one machine, or with a name or an IP
  address in `--control-listen`, were not affected. Upgrade every node: one of an
  earlier version still replaces the address.
- **A cluster node no longer answers its own votes**, whatever its `--peer`
  addresses lead to, so it cannot be elected without a majority.

### Added

- **A cluster node logs a peer it cannot reach**, with the address and the
  reason, after 3 seconds and then every minute. Nothing was logged before.

## [1.13.52] - 2026-12-27

A change of leader in a cluster no longer risks rows that were just stored. This
is the only change to the server since 1.13.51, and upgrading needs no changes.

### Fixed

- **A new cluster leader no longer replaces rows stored just before it was
  elected.** It took writes before it had applied the last ones of the leader
  before it. In a table without a primary key, a new row could then get the
  internal id of one of those and replace it, so a row whose `INSERT` had
  succeeded was gone, on every node. A new leader now takes writes once it holds
  the earlier ones. Only `elyrasql cluster` had this fault, 1.13.51 and older
  included.

## [1.13.51] - 2026-12-27

Two faults that could damage data are fixed: a power cut just after a start, and
`CONVERT TO CHARACTER SET` on a table that others write to. These are the only
changes to the server since 1.13.50, and upgrading needs no changes.

### Fixed

- **A power cut just after a start no longer risks the database.** A server that
  is stopped leaves a file that the next start has to recover. That start then
  marked the file as in order in the same sync as the list of pages in use, which
  the mark relies on. Where the power went before both were on the disk, the mark
  could be there without the list; the next start then wrote over pages in use,
  and the database could not be opened, or stopped with `DB corrupted`. The file
  is now marked only when it is closed, once all else is on the disk. Commits
  cost no more than before. 1.13.50 has this fault, and so do earlier versions
  with the same storage library.
- A start after a power cut in that moment could also stop once, with `assertion
  failed: !self.needs_recovery`, and work the next time.
- **`ALTER TABLE ... CONVERT TO CHARACTER SET` no longer damages an index when
  other sessions write to the table meanwhile.** A row stored while the indexes
  were built could be left with an entry under the old collation, which `CHECK
  TABLE` reports as `Corrupt`; `DROP INDEX` and `CREATE INDEX` repair it. The
  statement is now one transaction, which starts over if the table was written
  to. It is held in memory, so a table that needs more than
  `ELYRASQL_TXN_MAX_BYTES` (1 GiB) for its indexes is refused and left as it was.

## [1.13.50] - 2026-12-26

`GROUP BY` with many groups is no longer slow for some data. This is the only
change to the server since 1.13.49, and upgrading needs no changes.

### Fixed

- **`GROUP BY` with many groups no longer slows down with the square of their
  number** for some data: whole numbers in a `DOUBLE`, some texts that end in a
  number, dates, and multiples of a power of two. 200,000 groups of a `DOUBLE`
  took 5.9 seconds, now 0.03. The answers were right.

## [1.13.49] - 2026-12-26

A query that runs beside an `ALTER TABLE` no longer risks a wrong answer. This is
the only change to the server since 1.13.48, and upgrading needs no changes.

### Fixed

- **A query beside an `ALTER TABLE` no longer reads another column's values.** In
  the moment between the commit of the new definition and the caches learning of
  it, another statement could cache the new definition as the old one. A query
  that was reading the rows from before the change then used it, and could return
  a value of the wrong column, or no row. Rare, and seen only in queries that
  read; the stored rows were not changed. It was there in 1.13.48 too.

## [1.13.48] - 2026-12-25

Large statements no longer keep other connections waiting: neither while they
compute, which mattered most with one CPU, nor while a large write is committed
on a server started without accounts. Upgrading from 1.13.47 needs no changes.

### Fixed

- **Statements over many rows no longer keep other connections waiting.** What a
  statement computes after it has read its rows held one of the runtime's
  workers: merging the groups of a `GROUP BY`, sorting, comparing the halves of a
  `UNION`, building an `IN (SELECT ...)` list, staging an `UPDATE`. With one CPU
  nobody else was answered meanwhile, for longer the more rows there were. A
  statement that has read some thousand rows now leaves the worker to the others.
- **Committing a large write no longer stops every other connection** on a server
  started without accounts (`--user`, `--auth`). Each statement looked up whether
  any account is stored, and that waited for the commit to write its pages out:
  about half a second for an `UPDATE` of 1.2 million rows. The answer is now kept
  until an account is created or dropped.

## [1.13.47] - 2026-12-25

A recursive CTE or a large join no longer freezes the server while it runs, and
`rsa` is 0.10, which closes a timing attack on `caching_sha2_password` logins
without TLS. Upgrading from 1.13.46 needs no changes.

### Security

- `rsa` is 0.10, which closes the Marvin timing attack (RUSTSEC-2023-0071,
  GHSA-c38w-74pg-36hr). RSA is used only by `caching_sha2_password` logins on a
  connection without TLS. The advisory is no longer ignored in
  `.cargo/audit.toml`.

### Fixed

- **A recursive CTE or a large join could freeze the whole server** until it
  ended: no other connection was answered or accepted, no timer fired, and a
  `KILL` of the statement was not read. A CTE did it by chance, more often with
  few CPUs; a join streamed outside a transaction did between every 256 rows of
  its first table, however many combinations those made. Both now leave the
  runtime's worker to the other connections while they compute.

## [1.13.46] - 2026-12-24

Closes two leaks through `information_schema`, reads `LOAD DATA` files and
handles `ENUM` and `SET` as MySQL does, and adds `:=` in expressions,
`AES_ENCRYPT` and the privilege tables. Several statements MySQL refuses are
refused now: read "Upgrading" first, also if you load dumps of older versions.

### Upgrading

- **A number written to an `ENUM` or `SET` column is the member's place**, or a
  `SET`'s bits. It was taken for text: `1` was refused, or stored `''` outside
  strict mode, and `2` in an `ENUM('p','q','2')` was the third member, not the
  second.
- **`LOAD DATA` reads files as MySQL does.** Escapes (`\n`, `\t`, `\\`) are read,
  a quoted field may hold separators and line ends, an empty line is a row, and
  a clause that is misplaced or misspelt is 1064. `FIELDS TERMINATED BY ''` and
  a `CHARACTER SET` that is not UTF-8 are 1235.
- **An `ENUM` or `SET` that declares a member twice is refused** (1291), as is a
  `SET` member with a comma (1367) and a `DEFAULT` that is no member (1067).
- **A foreign key that MySQL refuses is refused**, in `CREATE TABLE` and `ALTER
  TABLE`, also with `foreign_key_checks = 0`: one that references a column that
  does not exist (3734), columns without a unique key (6125) or a column of
  another type, such as `BIGINT` to `INT` (3780). One to a table that does not
  exist is 1824 unless the checks are off. They were accepted. A dump with such
  a key has to be corrected first. Tables that have one keep it, and can be
  read, written and altered as before.
- `DROP INDEX` of the index a foreign key needs is 1553, and `MODIFY` of a
  column in one 1832, 1833 or 3780, as in MySQL. They broke the key.
- `CREATE TABLE ... LIKE` copies no foreign keys, as in MySQL.
- A row with NULL for a table's `HASH` expression is in the partition MySQL has
  it in (`p2` of 3, `p3` of 5), not always `p0`. No row is moved or changed:
  it matters to `PARTITION (p0)` and `TRUNCATE PARTITION`.
- Dropping an index or foreign key that does not exist is 1091 in every form.
- **Account statements that went on after their end are refused (1064).** What
  followed was ignored and the statement carried out: `DROP USER a x` dropped
  `a`. So are names that are none, as a reserved word without quotes: write
  `` CREATE USER `system` ``.
- **`GRANT` refuses what it does not do (1235)**: `INSERT`, `UPDATE` and
  `REFERENCES` on columns, `WITH GRANT OPTION` for less than `ALL PRIVILEGES`,
  `WITH ADMIN OPTION`. They were accepted and ignored, but for the first, which
  gave `SELECT` on the columns. **Such grants are still stored**: `SHOW GRANTS`
  now lists column grants, so look for `SELECT (...)` you did not give. A
  privilege there is none of is 1149.
- **A password with a backslash in `CREATE USER`, `ALTER USER` and `SET
  PASSWORD` is read as MySQL reads it**: `'a\\b'` is `a\b`. The backslashes were
  kept as written. Accounts that exist keep their password; a script that sets
  one again with the same text may set another.
- `mysql.user` no longer lists `root` where there is no such account, and lists
  the other accounts configured at startup.
- `REVOKE SELECT ON t` takes away `SELECT` on the columns of `t` too, as in
  MySQL.
- **`ORDER BY` an `ENUM` or `SET` column gives another order than before**, that
  of its members. See below.
- **`GROUP BY ... WITH ROLLUP` sorts its rows by the groups** and puts each
  subtotal after its own group, and `LIMIT` counts in that order, as in MySQL.
  The subtotals came after all the groups. Add an `ORDER BY` if a client counts
  on the old order.
- **A definition with a user variable is refused**, as in MySQL: a view (1351),
  a `DEFAULT` or a generated column (3772), a `CHECK` (3816). The value the
  variable had was stored. Those already created keep it; write the value itself
  in new ones.
- **`CAST` and `CONVERT` take MySQL's types only**; others are 1064, as in
  MySQL. Views, columns, triggers and routines already stored go on working, and
  are shown with MySQL's types; a dump made by an older version has to be
  changed. Write:

  | Before | Now |
  |---|---|
  | `CAST(x AS INT)`, `BIGINT`, `x::int` | `CAST(x AS SIGNED)` |
  | `CAST(x AS INT UNSIGNED)` | `CAST(x AS UNSIGNED)` |
  | `CAST(x AS TEXT)`, `VARCHAR(n)`, `STRING` | `CAST(x AS CHAR)`, `CHAR(n)` |
  | `CAST(x AS NUMERIC(p,s))` | `CAST(x AS DECIMAL(p,s))` |
  | `CAST(x AS TIMESTAMP)` | `CAST(x AS DATETIME)` |
  | `CAST(x AS BLOB)`, `VARBINARY(n)` | `CAST(x AS BINARY)` |

  `VARCHAR(n)` did not cut the text; `CHAR(n)` does.
- **Outside strict mode, NULL in a NOT NULL column is stored as the implicit
  default** (`0`, `''`) with a warning, by `UPDATE`, `INSERT ... SELECT` and an
  `INSERT` of several rows, as in MySQL. They were refused with 1048. So is a
  column left out that has no default (1364). Strict mode, the default, is as
  before.
- **A `DATE` column copied into a `BIGINT` one** gets `20200102000000`, as in
  MySQL. Such a statement was refused; `CAST(d AS DATE)` gives `20200102`.
- **`BIT` values come out as bytes in more places**: from a scalar subquery, `IF`,
  `CASE`, `GROUP_CONCAT` and `JSON_ARRAYAGG(b) OVER (...)`, and a `TEXT` or `BLOB`
  column stores a `BIT`'s bytes, not its digits. Use `b + 0` for the number.
- **Bytes that are not UTF-8 are refused in a `TEXT` column** (1366), as in
  MySQL. They were replaced with U+FFFD.
- **Outside strict mode `ALTER TABLE ... MODIFY` clips values** that do not fit
  the new type, with warnings. It was refused.
- **`LOAD DATA ... SET` is refused** (1235). The `SET` was ignored.

### Security

- **`information_schema.COLUMN_STATISTICS` showed every account the least and
  the greatest value of each column, and values between them, of any table
  `ANALYZE TABLE` had been run on.** An account sees those of the columns it may
  `SELECT` now.
- **A materialized view over `information_schema.ROUTINES` stored the bodies of
  every routine**, whoever created it. One over `ROUTINES`, `PARAMETERS`,
  `COLUMN_STATISTICS` or a privilege table is refused (1235). Drop those there
  are: what they stored stays until then.

### Added

- **`ALTER TABLE ... ORDER BY a, b DESC`** stores the rows in that order. With
  a primary key it does nothing but warn (1105), as in MySQL. It was 1064.
- **`information_schema.USER_PRIVILEGES`, `SCHEMA_PRIVILEGES`,
  `TABLE_PRIVILEGES` and `COLUMN_PRIVILEGES`** (they were 1235), with MySQL's
  columns and the rows `SHOW GRANTS` lists. An account without a global
  `SELECT` sees its own rows only.
- `SHOW CREATE USER` for an account configured at startup (it was 1396). Its
  password is not shown.
- `REVOKE IF EXISTS` and `REVOKE ... IGNORE UNKNOWN USER`.
- **`AES_ENCRYPT` and `AES_DECRYPT`**, with `block_encryption_mode`, init vectors
  and the key derivations `hkdf` and `pbkdf2_hmac`. The `cfb1` modes are refused
  (1235).
- **`:=` in an expression**: `SELECT @n := @n + 1 AS n, id FROM t ORDER BY v`,
  running totals, ranks within a group, `UPDATE t SET n = (@n := @n + 1) ORDER BY
  v`, also in prepared statements and stored programs. Where MySQL's answer
  depends on its plan, it is 1235; see `docs/mysql-compatibility.md`.
- `UPDATE t SET a := 1`.
- `CAST(x AS NATIONAL CHAR(n))`.

### Changed

- **`UPDATE` and `DELETE ... ORDER BY ... LIMIT n` read an index that has the
  order**, forwards or backwards, and stop at the limit. They read and sorted
  the whole table. The rows are the same. On a million rows, with a commit of
  4 ms: `UPDATE ... ORDER BY created LIMIT 1` 216 ms -> 4 ms, `DELETE ... ORDER
  BY created LIMIT 100` 256 ms -> 25 ms. A `WHERE` that passes next to no row
  costs more, 167 ms -> 205 ms, as the walk gives up after 50,000 rows and the
  table is read. A `SERIALIZABLE` transaction conflicts over what such a
  statement read, no longer over the whole table; the same goes for any scan
  that ended early.

### Fixed

- **`LOAD DATA` split a quoted field at the separators in it.** `"a,b"` in a CSV
  file became two fields, and the row's last was dropped with a warning.
  `ESCAPED BY`, `LINES STARTING BY` and `CHARACTER SET` were ignored, `""` in a
  quoted field was not one quote, and words of the statement were also looked
  for in the file's name. `PARTITION (...)` is supported.
- **An `ENUM` or `SET` value is stored as its member was declared**: `'P'` is `p`
  and `'b,a'` is `a,b`. It was stored as written, and its number was 0 when it
  differed in more than ASCII case. `DEFAULT` too. Rows stored before keep their
  spelling until they are written again.
- **An `ENUM` or `SET` column is its number** in `WHERE e`, `IF(e, ...)`, `NOT e`,
  `AND`, `OR`, `ABS()`, `ROUND()` and the other functions of numbers, `CAST(e AS
  SIGNED)`, `SUM(DISTINCT e)`, `SUM(e) OVER` and `NULLIF(e, 2)`. Its text was
  read as a number there, usually 0. `e + 1` is a `DOUBLE`.
- Outside strict mode a `SET` keeps the members a value does have. It became `''`.
- **`ENUM` and `SET` columns were sorted by their text**, not in the order their
  members were declared in: in `ORDER BY`, a window's `ORDER BY` and
  `GROUP_CONCAT(... ORDER BY ...)`. So `UPDATE` and `DELETE ... ORDER BY e LIMIT
  1` changed another row than in MySQL. Such a sort no longer reads an index on
  the column. (`MIN`, `MAX` and `<` compare the text, as in MySQL.)
- A `UNION` of `ENUM` columns is `VARCHAR(n)` in `CREATE TABLE ... AS`, not
  `LONGTEXT`.
- **`UNION`, `INTERSECT` and `EXCEPT` of one table with qualified columns**, as
  in `SELECT id FROM t WHERE t.k = 1 UNION SELECT id FROM t WHERE t.k = 2`, was
  1054 "Unknown column 't.k'". So were two `t PARTITION (...)`.
- One name for two tables of a `FROM` is 1066 where a column was named by it; it
  was 1054.
- `ALTER TABLE ... CONVERT TO CHARACTER SET ... COLLATE` did not look at the
  table's foreign keys. It is 3780, unless `foreign_key_checks` is off.
- 1451 and 1452 name the child table with its database, as in MySQL.
- An index made for a foreign key goes when a later index can serve it, as in
  MySQL.
- **`mysql.user` said `Y` in `Select_priv` for every account**, whatever it
  held, and listed `root` whether or not it was configured but no other startup
  account.
- **`GRANT SELECT ON *.* TO a, nobody` granted to `a`** before it failed on
  `nobody`: now all accounts are granted to or none.
- `GRANT SELECT (a), DELETE ON t` left out the `DELETE`.
- `SHOW GRANTS` did not list column grants.
- `DROP USER 'a'@` dropped `'a'@'%'`: it names the account at the empty host.
- `SHOW GRANTS FOR` with no or an unreadable name listed every account's
  grants; it is 1064.
- The views of `information_schema` have no `ENGINE` and no `TABLE_COLLATION`
  in `information_schema.TABLES`, as in MySQL.
- **A date or time could not be stored in a numeric column**: 1366, with
  internal names in the text. It is stored as its number (`20200102`,
  `20200102030405`), by every statement, trigger and variable.
- **`INSERT INTO t (int_col) VALUES ('2020-01-02')`** is 1265 `Data truncated
  for column`, and `'abc'` 1366 `Incorrect integer value: 'abc'`, as in MySQL.
- **NULL in a NOT NULL column outside strict mode**, and with `IGNORE` for every
  type, follows MySQL, also in `ON DUPLICATE KEY UPDATE`, triggers and `LOAD
  DATA`.
- **An `ENUM NOT NULL` column left out of an `INSERT`** was 1364. It gets its first
  member.
- **A `BIT` lost its type** in a scalar subquery, as a column of the outer query,
  in a window's `JSON_ARRAYAGG`, and in `IF`, `CASE`, `COALESCE` and `IFNULL`: a
  string function read its digits as text, or the wrong number of bytes.
- **`SELECT id, RAND(5) r FROM t ORDER BY r` sorted by other values than it
  showed**, and so did stored functions. `RAND(n)` draws in MySQL's order in
  `WHERE`, `HAVING`, `GROUP BY`, `UPDATE` and `DELETE` too.
- `SET @c := (@b := 5) + 1` left `@c` NULL.
- `CONVERT(x, DECIMAL(5,2))`, `CHAR(n)`, `DATETIME(n)` and other types with a
  length were 1305.
- `CAST(x AS CHARACTER(n))` and `NCHAR(n)` did not cut the text to `n`.
- **`SELECT 1 ORDER BY nope` was accepted.** The names in the `ORDER BY` and
  `GROUP BY` of a query without `FROM`, in the windows of a query, and in the
  query of `INSERT ... SELECT` and `CREATE TABLE ... AS`, also over no rows, are
  checked: 1054, 1109 and 3029 as in MySQL.
- A constant grouped by its position is NULL on the grand total of `WITH
  ROLLUP`.
- A view with `WITH ROLLUP` could be created and not read (1064).
- `GROUPING()` of what is not a group is 3602, and of a constant 1210.

## [1.13.45] - 2026-12-24

`SHOW GRANTS` answers for accounts configured at startup, and lists the
account's own grants when no other is named, as in MySQL.

### Upgrading

- `SHOW GRANTS` without `FOR` lists the account's own grants, as in MySQL. An
  account with global `SELECT` or `ADMIN` got every account's: ask `SHOW GRANTS
  FOR` each account in `mysql.user`.

### Fixed

- **`SHOW GRANTS` had no rows for an account configured at startup** (`--user`,
  `--auth`, `ELYRASQL_USER`), and `SHOW GRANTS FOR` it was 1141. It lists what
  the account's role gives. So too for a login to a server without accounts.

## [1.13.44] - 2026-12-23

Rights to define a table can be given on that table alone, a table that a
foreign key refers to is protected from `DROP TABLE`, and string functions read
a `BIT` column as bytes, all as in MySQL. A query stops when its client leaves
or the server shuts down. Read the list below before you upgrade.

### Upgrading

- **Grants of `CREATE`, `DROP`, `ALTER`, `INDEX` and `REFERENCES` have an effect
  when they are given by this version.** Those given before counted for `RENAME
  TABLE` and materialized views only, on a table or on `*.*`, and still do, so
  that an upgrade gives no account new rights: repeat the ones you want. `GRANT
  ALL` is as before.
- **`DROP TABLE` and `TRUNCATE` refuse a table that another table's foreign key
  refers to** (3730, 1701), as in MySQL. Migrations that drop the parent first
  need `SET foreign_key_checks = 0`, or both tables in one `DROP TABLE`.
- **A string function reads the bytes of a `BIT` column**, not its digits:
  `CONCAT(b)`, `LENGTH(b)`, `CAST(b AS CHAR)`, `b LIKE '6%'`, `JSON_ARRAY(b)`.
  Use `b + 0` for the number.
- A query is stopped when its client disconnects. It ran to its end.

### Added

- `REVOKE ALL PRIVILEGES, GRANT OPTION FROM account [, ...]`, with `IF EXISTS`
  and `IGNORE UNKNOWN USER`.
- `CAST(x AS UNSIGNED INTEGER)` and `SIGNED INTEGER`.
- `ALTER`, `INDEX`, `DROP`, `CREATE` and `REFERENCES` on one table let an account
  change that table. They took an administrator.

### Fixed

- **`DROP TABLE` of a table others refer to was carried out**, and left foreign
  keys without a parent.
- **A long query held up the server's shutdown** until it was done. SIGTERM
  stops running statements now.
- **A query ran on after its client had disconnected**, holding a thread and its
  memory.
- `b LIKE 'A'` over a `BIT` column found nothing, and string functions read its
  digits.
- An insert into a table whose foreign key's parent does not exist is 1452. It
  was 1146.
- A number or a date is stored in a `VARBINARY`, `BINARY` or `BLOB` column as its
  text from any source; from a column of another table it was refused (1366).

### Security

- `GRANT CREATE VIEW`, `CREATE USER`, `CREATE ROLE`, `CREATE TEMPORARY TABLES` and
  `DROP ROLE` were recorded as `CREATE` and `DROP`. They are not.

## [1.13.43] - 2026-12-23

MySQL's built-in functions, `SLEEP` and subqueries as operands; and table
definitions as in MySQL: `FIRST` and `AFTER` place the column, `BIT(n)` is a
type, and `SHOW CREATE TABLE` has MySQL's form. Fixes wrong rows beside an
`ALTER TABLE` and in joins over an index of another collation. Several results
change to MySQL's: read the list below before you upgrade.

### Upgrading

- **Binary strings are compared exactly in more places.** `UNHEX`, `CHAR`,
  `FROM_BASE64`, `COMPRESS` and `CONVERT(s USING binary)` return binary
  strings, as in MySQL: `UNHEX('41') = 'a'` is false now, and a client gets
  bytes. `CHAR(65 USING utf8mb4)` or `CONVERT(x USING utf8mb4)` gives text.
  `UPPER` and `LOWER` leave a binary string as it is.
- **A user variable keeps the collation of its string.** After `SET @u = 'A'
  COLLATE utf8mb4_bin`, or `SELECT bin_column INTO @u`, `@u = 'a'` is false.
- **More statements warn, and a strict write with such a warning is refused.**
  `SUM` and `AVG` of text that is no number, `CAST(x AS CHAR(n))` that cuts, a
  bit operator's string and several date functions raise 1292, and
  `GROUP_CONCAT` past `group_concat_max_len` 1260: an `INSERT ... SELECT` that
  stored the result fails, as in MySQL.
- `RAND(n)` gives MySQL's sequence for `n`. The argument was ignored.
- **`^` binds more tightly than `*`, `&` and `|`, and `<<` and `>>` more
  tightly than `&`**, as in MySQL: `6 & 5 ^ 3` is 6 (was 7), and `4 & 1 << 2`
  is 4. Expressions with parentheses are unaffected.
- `RAND()`, `UUID()`, `NOW()`, `SLEEP()`, `USER()` and the like are refused in
  a new generated column (3763) or CHECK (3814). Existing tables keep theirs,
  but a dump of one is refused until the expression is changed.
- `utc_date`, `utc_time` and `utc_timestamp` are the functions, also without
  parentheses. Quote a column with such a name, also in a view.
- `GROUP_CONCAT(... ORDER BY 1)` sorts by its first argument. `1` was a
  constant, and the values came in the order found.
- Regular expressions: an empty pattern is 3685, a binary string with a text
  one 3995; `$` and the POSIX classes match as MySQL's do. One longer than
  1 MiB, or whose program is, at 10 MiB, too large, is 3700: many long ones
  could take gigabytes of memory.
- `JSON_QUOTE` and `JSON_UNQUOTE` of a number are 3064, a NULL key of
  `JSON_OBJECT` 3158, and a binary string as a document 3144. In a document it
  is `base64:typeN:...`. `WHERE json_column` is true for every document but
  the number 0, and `JSON_VALID(1)` is 0.
- `COUNT(DISTINCT *)`, `SUM(a, b)`, and `DISTINCT` in `STDDEV`, `VARIANCE`, the
  `BIT_` and the `JSON_` aggregates are 1064. They ran, `DISTINCT` ignored.
- `UNIX_TIMESTAMP` of a time with a fraction is a DECIMAL, and a time read as
  an integer is rounded to a second first.
- A STORED generated column that uses a function whose result changed keeps its
  values until its row is written.
- **`ALTER TABLE ... FIRST` and `AFTER c` move the column now.** Migrations
  that have them give new tables another column order than the same migrations
  gave before; tables that exist stay as they are. An `INSERT` without a
  column list that was written for the old, wrong order needs a look. Such an
  `ALTER` rewrites every row in one transaction, so it is bound by
  `ELYRASQL_TXN_MAX_BYTES` and takes time on a large table; `ADD COLUMN` at
  the end does not. Other sessions' writes may wait for it, or get 1213
  (*the definition of table 't' changed*) and must be repeated.
- **A new `BIT(n)` column is `bit(n)`, not `bigint`**, and is sent as MySQL
  sends it: type BIT, with its bytes (`b'\x05'`), in both protocols. Drivers
  give bytes, a bit string or a boolean where they gave a number; `b + 0` is a
  number. A value over `n` bits is 1406 in strict mode. **A `BIT` column of an
  existing table stays a `bigint`** with its values; `ALTER TABLE t MODIFY b
  BIT(4)` makes it one, and is refused if a value does not fit.
- `SHOW CREATE TABLE`, `SHOW COLUMNS`, `SHOW INDEX` and `information_schema`
  give types, defaults, expressions and options as MySQL prints them. A schema
  diff against text saved from an earlier version shows every table as
  changed. `COLUMN_DEFAULT` of a text column has no quotes (`x`, not `'x'`).
- `SHOW COLUMNS ... LIKE`, `WHERE` and `FULL` are followed; they were read
  past.
- A new view with `SELECT *` keeps the columns its tables had when it was
  created, as in MySQL. An existing view still follows its tables; create it
  again to fix its columns.
- `ON UPDATE CURRENT_TIMESTAMP` works on new columns; it was accepted and
  ignored. An existing column gets it with `ALTER TABLE ... MODIFY`.
- Refused now, as in MySQL: two foreign keys of the same name in a table
  (1826), two CHECKs of the same name in a table (3822), a prefix length on a
  column that is not a string (1089), a primary key column declared `NULL`
  (1171), and an integer column's `DEFAULT` that is no number (1067).
- Dropping a column takes it out of an index over several columns, as in
  MySQL; such an index was dropped. A `UNIQUE` one that has duplicates without
  the column refuses the `ALTER` (1062).
- Refused now, because it was accepted and dropped: a key, a CHECK, a foreign
  key, `AUTO_INCREMENT` or a generated column in `CREATE TABLE (columns) AS
  SELECT` (1235). Add it with `ALTER TABLE` afterwards. `NOT NULL`, `DEFAULT`
  and `COMMENT` are kept.
- After a downgrade, tables open as before, but an older version treats a
  `BIT` column as a `BIGINT UNSIGNED` without a limit, does not stamp `ON
  UPDATE` columns, and prints `SHOW CREATE TABLE` in its own form.

### Added

- **MySQL's built-in functions**, but for a short list in [MySQL
  compatibility](docs/mysql-compatibility.md): `QUOTE`, `MAKE_SET`,
  `EXPORT_SET`, `INTERVAL(n, ...)`, `BIT_LENGTH`, `LOCATE` with a start,
  `INET_ATON`, `INET6_ATON`, `INET6_NTOA`, `IS_IPV4` and its siblings,
  `UUID_TO_BIN`, `BIN_TO_UUID`, `IS_UUID`, `MAKETIME`, `PERIOD_ADD`,
  `PERIOD_DIFF`, `GET_FORMAT`, `COMPRESS`, `RANDOM_BYTES`, `FORMAT_BYTES`,
  `CONVERT(s USING charset)`, `REGEXP_INSTR`, and the optional arguments of
  the `REGEXP_` functions.
- **`SLEEP` and `BENCHMARK`**, which hold up no other connection and end at
  `KILL` and at `ELYRASQL_QUERY_TIMEOUT_MS`.
- `COUNT(DISTINCT a, b)`; `SOUNDS LIKE`; `FROM DUAL` everywhere MySQL takes it;
  `_binary b'101'`.
- A subquery, correlated or not, as an operand of `LIKE`, `REGEXP`, `IN`,
  `BETWEEN`, `CASE` and the rest, and in `SET @v = (SELECT ...)`.
- `&`, `|`, `^`, `~`, `<<` and `>>` on binary strings.
- `ALTER TABLE t ADD (a INT, b VARCHAR(5))`.
- `RENAME TABLE a TO b, c TO d`: several tables, swaps (`a TO tmp, b TO a,
  tmp TO b`) and views, as a whole or not at all, with the rights MySQL asks
  for: `ALTER` and `DROP` on the old name, `CREATE` and `INSERT` on the new.
- `CHECK TABLE`, `CHECKSUM TABLE`, `OPTIMIZE TABLE` and `REPAIR TABLE`, and
  `ANALYZE TABLE` of several tables. `CHECK TABLE` reads every row and
  compares every index with the rows. The number `CHECKSUM TABLE` gives is
  ElyraSQL's own, not the one MySQL has for the same rows.
- `ON UPDATE CURRENT_TIMESTAMP`.
- Index comments, `DESC` key parts, prefix lengths and `INVISIBLE` are kept
  and shown. They do not change how the index is used.

### Fixed

- `RPAD` and `LPAD` with an empty or NULL pad, or a negative length.
- `JSON_QUOTE(c) = '"A"'` was false for every row.
- `WHERE id = FLOOR(1 + RAND() * 6)` read `RAND()` once for the query when `id`
  has an index, and so never found no row or two, as MySQL can.
- `HEX(1.7e0)`, `NULLIF(x'05', 5)`, `STRCMP` of numbers, `GREATEST` and `LEAST`
  of equal strings, and `ROUND`, `CEIL`, `FLOOR` and `TRUNCATE` of numbers a
  DOUBLE does not hold exactly.
- A string is read as a number once for an `IN` list, with one warning.
- `SELECT *` without a table is 1096.
- **`ALTER TABLE ... ADD`, `MODIFY` and `CHANGE` ignored `FIRST` and `AFTER
  c`**, so `INSERT INTO t VALUES (...)` and `SELECT *` had another column
  order than MySQL. An unknown column after `AFTER` is 1054.
- **A statement beside an `ALTER TABLE` could use the old definition for new
  rows.** An `INSERT` stored values in the wrong columns, and a `SELECT` gave
  another column's values or ended the connection. The query is run again from
  one snapshot now; the `INSERT` is repeated or refused with 1213.
- **A join could use an index of another collation than it compares under**, in
  a transaction and with `DISTINCT`, `LIMIT`, `GROUP BY` or an outer join: `ON
  x.ci_column = t.bin_column` also gave rows that differ in case, and `ON
  x.bin_column = t.c COLLATE utf8mb4_0900_ai_ci` lost some.
- `BIT(64)` with all bits set was -1 in arithmetic.
- A scan in a transaction that has written very many rows took time by the
  square of their number.
- An index over an expression (`KEY k ((a + 1))`) is 1235 in `CREATE TABLE`,
  `CREATE INDEX` and `ALTER TABLE`.
- An unnamed CHECK is numbered from 1 (`t_chk_1`), as MySQL does.

## [1.13.42] - 2026-12-23

Fixes statements that deleted or changed rows they were not to: `DROP` and
`TRUNCATE PARTITION` could empty the whole table, `PARTITION (p0)` in a
`DELETE` or `UPDATE` was ignored, and a joined `DELETE` with a misleading alias
got past the check of its rights. Stored routines and triggers get MySQL's
rights, and many statement forms are new. Upgrade before you use partitions.

### Upgrading

- **A stored procedure or function created since 1.13.42 takes
  `EXECUTE`, and runs as its definer**, as in MySQL. What is in the database
  before the upgrade keeps running as it did: every account may call it, with
  its own rights. So nothing changes until a routine is created again, by a
  migration, by a restored dump or by hand. An application whose account is no
  administrator then gets 1370 until you grant it: `GRANT EXECUTE ON *.* TO
  app`, or `GRANT EXECUTE ON PROCEDURE p TO app`. The grant
  can be given right after the upgrade, before that happens. Accounts configured at startup
  (`--user`, `--auth`) need no grant.
- **Look through your routines before you create them again**: without `SQL
  SECURITY INVOKER` they now read and write what their definer may, for
  everyone with `EXECUTE`. They used to stop at what the caller may.
- A routine from before is shown as `SQL SECURITY INVOKER`, which is how it
  runs; it was shown as `DEFINER`. A dump restores it as such, and it then
  takes `EXECUTE`. `ALTER PROCEDURE p SQL SECURITY {DEFINER | INVOKER}` makes
  it one like any other, too.
- **`GRANT EXECUTE` was accepted and ignored, and `CREATE ROUTINE` and `ALTER
  ROUTINE` were stored as `CREATE` and `ALTER`.** Give them again, and revoke
  `CREATE` and `ALTER` where they were not meant (they show in `SHOW GRANTS`).
- **A trigger created since 1.13.42 runs as its definer**, not as an
  administrator. `DEFINER = app` was ignored: such a trigger now needs that
  account to have the rights its body uses. Triggers from before go on as
  administrator.
- **A definer that is no account is 1449 when the routine or trigger runs**, as
  in MySQL: a dump with ``DEFINER=`shop`@`localhost` `` needs that account
  first, or every write to a table with such a trigger fails. The `CREATE`
  gives note 1449. An account configured at startup is found by its name, on
  any host. The same happens when the server is started with another `--user`
  than the one that created them, or with its first: create an account of the
  old name, with `ACCOUNT LOCK` if no one is to log in with it.
- `information_schema.ROUTINES`, `SHOW PROCEDURE STATUS` and `SHOW CREATE
  PROCEDURE` show an account the new routines it has a privilege on, and the
  body only of its own or with `SELECT` on `*.*`.
- `Com_select` in `SHOW STATUS` no longer counts `SHOW` and `EXPLAIN t`, nor
  `Com_insert` `REPLACE` and `INSERT ... SELECT`: they have MySQL's counters of
  their own. `SHOW STATUS` gives the connection's `Com_` counters, and `SHOW
  GLOBAL STATUS` the server's. The Prometheus metrics are unchanged.
- **`UPDATE t SET a = a + 1, b = a` gives `b` the new `a`**, as in MySQL: the
  assignments of a single-table `UPDATE` run from left to right. `b` got the
  old value.
- **`t PARTITION (p0)` reads and writes that partition only.** The clause was
  read and dropped, so a `SELECT` returned, and a `DELETE` deleted, the rows of
  every partition.
- **`ALTER TABLE t DROP PARTITION p` and `TRUNCATE PARTITION p` could delete
  every row of the table.** That happened when a partition's bound was not a
  plain whole number: `RANGE COLUMNS (d) (... LESS THAN ('2010-01-01'))`,
  `RANGE (TO_DAYS(d)) (... LESS THAN (TO_DAYS('2010-01-01')))`, `LESS THAN
  (5+5)`. Every version since 0.8.8 is affected. **If you have run them on such
  a table, check what is left.** They work now for tables created from here on.
  A table created before did not keep its bounds, and its partitions are
  refused (1235): create it again, or delete the rows with a `WHERE`.
- NULL in a `LIST` partition is kept, and `DROP PARTITION` of the first `RANGE`
  partition deletes the rows with NULL, as in MySQL.
- `CREATE TABLE IF NOT EXISTS t ... PARTITION BY` leaves the partitioning of a
  table that is there; it replaced it.
- `sql_mode = 'ANSI'` sets its modes (`||` joins strings, `"a"` is a name); it
  was stored and did nothing.
- **An `ORDER BY` or `LIMIT` after a query in parentheses is applied**:
  `(SELECT ... LIMIT 5) ORDER BY a LIMIT 1` returned five rows.
- `FOUND_ROWS()` is the number of rows of the last `SELECT`, and without its
  `LIMIT` after `SQL_CALC_FOUND_ROWS`.
- `SET` checks the names, scopes and values of everything in its list before
  it sets anything. An unknown variable is 1193 (was 1235), and `sql_mode`
  with an unknown mode is 1231: it was taken. `NO_AUTO_CREATE_USER`, which
  older frameworks set and MySQL 8 refuses, is still taken, with warning 3090.
- An unqualified column in an `UPDATE` over a join belongs to the table that
  has it, and is 1052 when several do. `UPDATE` and `DELETE` over a join with
  `ORDER BY` or `LIMIT` are 1221.
- `UPDATE` and `DELETE` over a join take privileges on the tables they name;
  they took global ones. Accounts with table grants can now run them.
- **`CREATE TABLE t (a INT) SELECT b FROM u` is refused** (1235) when the
  query's columns are not named as the declared ones, in their order. `b` was
  stored in `a`; MySQL makes a table with both. Write `SELECT b AS a`.
- A derived table without an alias is 1248 (was 1105), and an unknown savepoint
  1305. Savepoint names have no case.
- `SELECT ... INTO @v` reports one affected row, as in MySQL.
- The database files are as they were. After a downgrade, a view or a stored
  program that uses one of the forms added here fails when it is used.

### Security

- **`DELETE FROM b USING a b JOIN ...` was checked against the alias.** It
  deletes from `a`, which is called `b` there, but asked for `DELETE` on the
  table `b`: an account with `DELETE` on one table could delete rows of any
  table it had `SELECT` on. The table's own name decides now. 1.13.41 is
  affected; older versions were not tested.

### Added

- **`ALTER PROCEDURE` and `ALTER FUNCTION`** with `COMMENT`, `SQL SECURITY`,
  the data access and `LANGUAGE SQL`.
- **`EXECUTE`, `CREATE ROUTINE` and `ALTER ROUTINE`**, on `*.*`, `db.*` and `ON
  {PROCEDURE | FUNCTION} name`, also `WITH GRANT OPTION`, through roles, and in
  `SHOW GRANTS`. Who creates a routine may run, alter and drop it. The grants
  go with the routine and the account, and follow `RENAME USER`.
- **`CREATE TRIGGER ... {FOLLOWS | PRECEDES} other`**, and the order in
  `ACTION_ORDER`. `CREATED` and `DEFINER` of a trigger are its own.
- `SHOW STATUS` has MySQL's `Com_` counters: `Com_call_procedure`,
  `Com_alter_function`, `Com_kill` and some hundred others, for the server and
  for each connection, and takes any `LIKE` pattern and `WHERE`.
- Warning 4005 when an account that is a definer is created, dropped or
  renamed.
- `USE`, `FORCE` and `IGNORE INDEX`, `STRAIGHT_JOIN`, `HIGH_PRIORITY` and the
  `SQL_*` modifiers of a `SELECT`. The hints change no plan; an unknown index
  is 1176.
- `SQL_CALC_FOUND_ROWS`, with `UNION` and prepared statements.
- `TABLE t` and `VALUES ROW(...)`, as statements, in derived tables, `UNION`,
  subqueries, `INSERT`, `REPLACE` and `CREATE TABLE ... AS`; `REPLACE ... SET`;
  `DEFAULT` and columns in a `VALUES` list.
- `UPDATE` and `DELETE` over a join when the table has no primary key.
- `PARTITION BY` over an expression and with `COLUMNS`, `DROP` and `TRUNCATE
  PARTITION` of several partitions, `TRUNCATE PARTITION ALL`, and MySQL's
  errors for a partitioning that makes no sense.
- `WITH ... UPDATE`, `WITH ... DELETE` and `INSERT INTO t (WITH ...)`.
- `SET GLOBAL`, `SET @@GLOBAL.x`, `x = DEFAULT`, `SET GLOBAL TRANSACTION` and
  `SHOW GLOBAL VARIABLES`, for the sessions that connect afterwards and until
  the server stops. `SET PERSIST` stays refused: nothing would keep the value.
  So does every variable whose promise ElyraSQL would not keep.
- `JSON_TABLE` in `FROM`, with `NESTED PATH`, and with a document from a table
  before it.
- With `ELYRASQL_STMT_DESCRIBE`, a prepare describes the columns of derived
  tables, CTEs and the forms above.

### Fixed

- **`SQL SECURITY DEFINER`, the default, was accepted and ignored**: the body
  ran with the rights of the caller, while `CURRENT_USER()` said `root@%`,
  and it did so for `INVOKER` too.
- **`DEFINER` of a trigger was accepted and ignored**: every trigger ran as
  administrator, and was shown as ``DEFINER=`root`@`%` ``.
- A stored function called with the name of the current database (`SELECT
  shop.f(1)`) was 1305 unless that was `elyra`, and errors about routines named
  `elyra` whatever the current database is.
- `SHOW CREATE PROCEDURE other.p` is 1305, as in MySQL, not 1049.
- `LANGUAGE` other than SQL in `CREATE PROCEDURE` or `FUNCTION` is refused; it
  was ignored.
- `CREATE`, `ALTER` and `DROP` of a routine with a comment, a newline or
  several spaces between its first words; they were 1064 or 1235.
- `SAVEPOINT` outside a transaction was 1105. It does nothing, as in MySQL.
- `SET @x = LAST_INSERT_ID()`, `ROW_COUNT()`, `FOUND_ROWS()` and `DATABASE()`
  read the session's values.

## [1.13.41] - 2026-12-22

Fixes `DELETE` statements that deleted the wrong rows: `ORDER BY` was ignored,
and so was the `LIMIT` of a `DELETE` over several tables. Every earlier version
is affected. Upgrade before running such statements.

### Upgrading

- `DELETE` of several tables with `ORDER BY` or `LIMIT` is refused (1064), as
  in MySQL. It ran without them.
- `ORDER BY 1` in an `UPDATE` or `DELETE` is 1054, as in MySQL: there is no
  select list for it to be a position in.

### Fixed

- **`DELETE ... ORDER BY ... LIMIT n` deleted the wrong rows.** `ORDER BY` was
  checked and then ignored: `DELETE FROM t ORDER BY created LIMIT 100` deleted
  the first 100 rows found, most often those with the lowest primary keys.
  Every earlier version does this. An `UPDATE` sorted its rows.
- **`DELETE a FROM a JOIN b ... LIMIT n` deleted every row the join found.**
- `DELETE ... WHERE <correlated subquery> LIMIT 0` deleted one row.
- `ORDER BY` a subquery in `UPDATE` and `DELETE`; it was 1235 in an `UPDATE`.
- Rows are deleted in the order given, which triggers see, and which lets
  `DELETE FROM tree ORDER BY id DESC` delete a table that references itself.
- `UPDATE ... LIMIT` stops reading at the limit, and `ORDER BY ... LIMIT` no
  longer holds every matching row in memory.

## [1.13.40] - 2026-12-22

`KILL`, `UNSIGNED` and `ZEROFILL` for `DECIMAL` and floating-point columns,
and hex and bit literals as numbers. Three silent wrong results are fixed:
aggregates in a transaction lost rows of a table with an exact multiple of
8192, `WHERE i = 0x05` found none, and an expression over a `utf8mb4_bin`
column was compared without regard to case. A number outside its column's range
is refused; it was stored as it was.

### Upgrading

- **A value outside a `DECIMAL(p,s)` or `FLOAT` column's range is refused**
  with 1264 in strict mode, and clipped with a warning without it or with
  `IGNORE`, as in MySQL. Writes that stored `1234.5` in a `DECIMAL(5,2)` fail
  now: give the column a type that holds its values. A generated column whose
  value does not fit fails the write as well.
- **Values already stored out of range stay as they are** and can be read,
  also after an UPDATE of other columns. **Restoring a `mysqldump` clips them,
  with no more than a warning**, because the dump turns strict mode off. Look
  for them before you rely on a dump: `SELECT * FROM t WHERE ABS(a) >= 1000`
  for a `DECIMAL(5,2)`. `ALTER TABLE t MODIFY a DECIMAL(10,2)` makes room.
- A column whose stored `DEFAULT` is out of range keeps it, but an INSERT that
  uses it is refused, and so is a dump that declares it (1067).
- A new `FLOAT` column is declared `float`, not `double`, and refuses values
  over 3.4e38. Existing ones stay `double`. `information_schema` gives a
  `DOUBLE` the precision 22, as MySQL does, not 53.
- After a downgrade, tables with `DECIMAL`, `FLOAT` or `DOUBLE` `UNSIGNED`, or
  with `ZEROFILL`, can be read and written, but an older version does not
  check their range, sends no zeros, and cannot read back its own `SHOW CREATE
  TABLE` of them. A function or procedure that uses such a type cannot be run
  there.
- `ELYRASQL_QUERY_TIMEOUT_MS`, where it is set, now also stops work it did not
  reach: correlated subqueries, recursive CTEs, projections, lock waits, and
  the reads of `INSERT ... SELECT`, `UPDATE`, `DELETE`, `ALTER TABLE` and
  `CREATE INDEX`. The client was already told that the statement timed out;
  the work went on behind it.
- **An expression over a `utf8mb4_bin` column is compared exactly**, as in
  MySQL. A query that relied on `UPPER(b) = 'a'` or `CONCAT(b, '') = 'A'`
  matching without regard to case returns fewer rows now, and `GROUP BY`,
  `DISTINCT` and `COUNT(DISTINCT ...)` over such an expression more groups.
  Write `COLLATE utf8mb4_0900_ai_ci` where that is wanted. CHECK constraints,
  triggers and procedures follow the same rule from the first start;
  a STORED generated column keeps its values until its row is written.
- `CREATE TABLE ... AS SELECT` gives a column the collation of its source,
  and `information_schema.COLUMNS` shows a view's: a copied `utf8mb4_bin`
  column became `utf8mb4_0900_ai_ci`. A table made before keeps what it has.
- Two different explicit collations are 1267 also inside a function:
  `CONCAT(a COLLATE utf8mb4_bin, '') = b COLLATE utf8mb4_0900_ai_ci`.
- `INSTR`, `LOCATE`, `POSITION` and `FIND_IN_SET` over case-insensitive
  strings find a string in other case, as in MySQL; they looked for the exact
  bytes.

### Added

- **`KILL [CONNECTION | QUERY] expr`**, as in MySQL 8.4; it was error 1235.
  `KILL QUERY` interrupts the running statement (1317), whose transaction and
  connection go on; `KILL` closes the connection and rolls back its
  transaction. An account may kill its own connections, and others with
  `ADMIN`. It works on replicas and Raft followers too. A write that has been
  handed over to be committed is not interrupted. See
  [KILL](docs/mysql-compatibility.md#kill).
- **`UNSIGNED` and `ZEROFILL` for `DECIMAL`, `NUMERIC`, `FLOAT`, `DOUBLE` and
  `REAL`**, `FLOAT(m,d)` and `DOUBLE(m,d)`, and `ZEROFILL` for the integer
  types, in tables and in stored programs. They were syntax errors. `SHOW`,
  `information_schema` and `mysqldump` keep the declaration, and a `ZEROFILL`
  column is sent with its zeros (`0004.50`).

### Fixed

- **Aggregates in a transaction lost rows** when a table held an exact
  multiple of 8192: `BEGIN; SELECT COUNT(*) FROM t` over 8192 rows was 0, and
  `SUM`, `MIN`, `MAX` and `GROUP BY` lacked the last batches too. Outside a
  transaction they were right.
- **A number outside its column's range was stored as it was**: `1234.5` in a
  `DECIMAL(5,2)`, or `1000.00` for `999.995`. INSERT, UPDATE, REPLACE, ON
  DUPLICATE KEY UPDATE, LOAD DATA, ALTER TABLE, triggers, generated columns
  and defaults (1067) now do what MySQL does, and a number rounded to its
  column is note 1265.
- **`ALTER TABLE ... ADD` of a generated column gives the rows there are its
  value.** They had NULL in it until they were next updated.
- **An expression over a `utf8mb4_bin` column keeps its collation.** `UPPER(b)
  = 'a'`, `CONCAT(b, c) = 'aa'`, `COALESCE(b, 'z')`, `IF`, `CASE`,
  `SUBSTRING`, `TRIM`, `REPLACE` and the rest compared without regard to case,
  and returned rows MySQL does not, without an error. So did `IN`, `LIKE`,
  `BETWEEN`, joins, `ORDER BY`, `GROUP BY`, `DISTINCT`, `COUNT(DISTINCT ...)`,
  `MIN`, `MAX`, `UNION` and windows over one, a computed column of a derived
  table or view, `NEW` and `OLD` in triggers, and `UPDATE` and `DELETE`. One
  rule, MySQL's coercibility, now decides them all, and it is the one
  `COLLATION()` answers by.
- A comparison of several operands (`IN`, `BETWEEN`, `CASE x WHEN`,
  `GREATEST`, `LEAST`) is made under one collation, that of all of them.
- `INSTR`, `LOCATE`, `POSITION`, `FIELD` and `FIND_IN_SET` compare under the
  collation of their arguments: `INSTR('ABC', 'b')` is 2; it was 0.
- `s = x'41'` and `s = _binary 'A'` over a column `s` compare under the
  column's collation, and find `'a'` too when it is case-insensitive.
- **A write that a Raft leader could not confirm says so** (`commit not
  confirmed`) however the leadership ended. When the leader lost contact with
  its quorum the client was told `lost quorum contact (lease expired)`, and in
  a narrow race `not the leader`, as if the write had been refused; the next
  leader may still commit it, and a client that wrote again without a unique
  key stored its row twice.
- **Hex and bit literals are numbers where MySQL reads one.** `x'05'`, `0x05`,
  `b'101'` and `0b101` are binary strings that act as numbers in arithmetic,
  against a numeric column or value, and stored in a numeric column. They were
  read as text: `WHERE i = 0x05` found no rows, `x'05' + 0` was 0 and
  `INSERT INTO t (i) VALUES (0x05)` failed with 1366. Bytes that are not
  written as a literal (a column, a parameter, `_binary '...'`) are text, as
  before.
- **A binary string is read as a number** where a text one is: `vb + 1`,
  `vb = 7`, `IF(vb, ...)`, `SQRT(vb)` and `SUM(vb)` over a `VARBINARY`
  column. Arithmetic was refused with 1366, and the others gave no rows, false
  or NULL. One that is not all a number raises 1292, an error in a strict
  write.
- **`b'101'` and `0b101`** are read; `b'101'` was refused with 1235 and `0b101`
  was an unknown column. A literal of other digits (`b'2'`, `x'abc'`) is 1064.
- **`HEX()` of an unsigned, DECIMAL or DOUBLE number** writes the number; it
  wrote the hex of its digits as text. `BIN`, `OCT` and `CONV` read all 64
  bits and stop at the largest number instead of wrapping around, and are NULL
  for an empty string.
- **`ALTER TABLE ... ADD | MODIFY | CHANGE COLUMN ... CHECK (...)`** keeps the
  CHECK, and refuses with 3819 when a row fails it. It was dropped without a
  word.
- `~` inside parentheses and function calls (`HEX(~0)`), and before a hex or
  bit literal; it was a syntax error.
- `CHAR()` of a number above 255 is its bytes: `CHAR(16706)` is `AB`.

## [1.13.39] - 2026-12-22

Stored functions, SQL statements and subqueries in BEFORE triggers, and
comparisons with `ANY`, `SOME` and `ALL` of a subquery. Local variables and
parameters of stored programs take their declared type. Two silent wrong
results are fixed: `NULL NOT IN` an empty set lost rows, and a `utf8mb4_bin`
value from a subquery was compared without regard to case.

### Upgrading

- **A trigger that writes a table in use by the statement that fired it is
  refused with 1442**, as in MySQL: `CREATE TRIGGER ... AFTER INSERT ON t FOR
  EACH ROW UPDATE t SET ...` ran before, and every INSERT into `t` now fails.
  Set the column with `SET NEW.col` in a BEFORE trigger instead. Look for
  such triggers in `SHOW TRIGGERS` before upgrading.
- **BEFORE triggers with SQL statements run.** The writes that fired them
  were refused with 1235, so a trigger stored that way takes effect now.
- AFTER triggers run after each row, not after the last one: one that reads
  its own table sees the rows written so far. An INSERT, UPDATE or DELETE of
  many rows from a table whose triggers run SQL took about 13 % longer in
  our measurements (20,000 rows, a trigger that logs each); tables without
  triggers, or with triggers that only set `NEW` or signal, are as fast as
  before.
- **Stored functions can be created.** A dump with `--routines` that was
  restored with `mysql --force` left its functions out; restore them now. A
  function that says none of `DETERMINISTIC`, `NO SQL` and `READS SQL DATA` is
  accepted. An older version cannot open them: after a downgrade, statements
  and views that call one fail with 1305.
- `SELECT ... INTO` a local variable is held to strict mode: `SELECT CAST('x'
  AS SIGNED) INTO v` in a procedure or trigger is error 1292, as in MySQL. It
  gave 0.
- `information_schema.ROUTINES` has MySQL's columns in MySQL's order;
  `DTD_IDENTIFIER` moved, and is NULL for a procedure instead of `''`.
- `NEW.id` in a BEFORE INSERT trigger is 0 when the row is to have its next
  `AUTO_INCREMENT` value, as in MySQL. It was the value itself.
- Local variables and parameters of procedures and triggers now have their
  declared type, those stored before the upgrade too. A value that does not fit
  (`SET v = 'abcdef'` of a `VARCHAR(3)`, `300` of a `TINYINT`, `'x'` of an
  `INT`) was kept as it was; it is now an error in strict mode, and cut or
  clipped with a warning without it, as in MySQL. `DECIMAL(4,1)` rounds, and
  `INT` does: `SET v = 7 / 2` is 4.
- `CREATE PROCEDURE` and `CREATE TRIGGER` refuse a type that is none
  (`DECLARE v VARCHAR`, `DECLARE v INT NOT NULL`) and a variable in `LIMIT`
  that is no integer. What is stored already loads and runs.

### Added

- **SQL statements and subqueries in BEFORE triggers**, `CALL` with `NEW.col`
  as an `OUT` argument included; see [Triggers](docs/mysql-compatibility.md#triggers).
- **Stored functions**: `CREATE`, `DROP` and `SHOW CREATE FUNCTION`, `SHOW
  FUNCTION STATUS`, `information_schema.ROUTINES`, and calls wherever an
  expression may stand; see
  [Stored functions](docs/mysql-compatibility.md#stored-functions).
- `DO expression, ...`.
- `information_schema.PARAMETERS`, of procedures and functions.
- Comparisons with `ANY`, `SOME` and `ALL` of a subquery: `x > ANY (SELECT
  ...)`, `x >= ALL (SELECT ...)` and the rest, correlated or not, in every
  clause. Only `= ANY` and `<> ALL` were taken; the others were 1235.
- `(SELECT a, b ...) IN (...)`, a subquery's row in a list or a subquery.

### Fixed

- `LAST_INSERT_ID()` after an INSERT is the statement's own, not one an
  AFTER trigger's INSERT generated.
- A generated column is computed again when a BEFORE trigger changes a column
  it is computed from. It kept the value from before the trigger.
- `NOW()` in a trigger's statement is the time of the statement that fired
  it.
- A multi-table DELETE runs its triggers in the order the join reaches the
  rows. The order was random.
- Triggers that fire triggers many tables deep are given stack to run on.
- Local variables and parameters of stored programs take their declared type,
  as in MySQL: conversion, length, precision and rounding, `UNSIGNED`, `ENUM`,
  `SET`, `YEAR`, `BIT`, the binary types and `JSON`, in `DECLARE ... DEFAULT`,
  `SET`, `SELECT ... INTO`, `FETCH`, `GET DIAGNOSTICS` and `CALL`, with MySQL's
  errors, warnings and notes under the routine's own `sql_mode`. Only dates and
  times were converted. A failed assignment leaves NULL, and handlers can take
  its error.
- The error of a `DEFAULT` no longer runs an outer block's handler when the
  block has one for it, as in MySQL.
- A `JSON` variable is a document in an expression (`JSON_ARRAY(j)` nested it
  as a string), and a `DOUBLE` one a DOUBLE.
- `LIMIT n` in a routine, with an `n` that is no integer, is 1064 at `CREATE`:
  `The variable "n" has a non-integer based type`.
- **`NULL NOT IN` an empty set was NULL**, not 1: `WHERE x NOT IN (SELECT ...)`
  lost the rows whose `x` is NULL when the subquery returned no rows, for
  that row or at all. `NULL IN` an empty set is 0.
- **A value read from a `utf8mb4_bin` column lost its collation** when a
  subquery returned it or read it from the outer row: `WHERE c IN (SELECT b
  ...)`, `c = (SELECT b ...)` and `WHERE i.c = o.b` in a correlated subquery
  matched `'A'` with `'a'`. An index is used as before where both columns are
  `_bin`; where only the value is, the rows are read, as in MySQL.
- `(1, 2) IN ((SELECT x, y ...))`, a subquery in double parentheses, is the
  subquery's rows, not one row: 1242 for several and NULL for none before.

## [1.13.38] - 2026-12-21

Window functions over any FROM, comparisons of rows, `GROUP BY` a subquery,
`RENAME USER` and `SHOW CREATE USER`, and `CASE`, `SIGNAL` and `GET
DIAGNOSTICS` in procedures and triggers. One security fix, for accounts with
column grants, and three silent wrong results: index joins over different
types that lost rows, aggregates that ran without their `OVER`, and `OUT`
arguments that never reached a local variable. `COALESCE`, `IF`, `CASE`,
`GREATEST` and `LEAST` have one type for mixed arguments.

### Upgrading

- `NOW(n)`, `CURTIME(n)`, `SYSDATE()` and column defaults of
  `CURRENT_TIMESTAMP` follow the session's `time_zone`, as `NOW()` already
  did. A session with an offset (`SET time_zone = '+02:00'`) stored UTC
  through a `DEFAULT CURRENT_TIMESTAMP`; it now stores its local time, as in
  MySQL. Rows already written are not changed. Sessions in UTC see no
  difference.
- A DOUBLE of `1e15` or more, or below `1e-15`, is written with an exponent,
  as MySQL writes it: `1e20` where it was `100000000000000000000`.
- `ROW_NUMBER() OVER (...) - 2` over the first row is 1690, `BIGINT UNSIGNED
  value is out of range`, as in MySQL: cast it to SIGNED where a negative
  result is meant.
- Without `ORDER BY`, a query with window functions returns its rows in the
  order of the last window's sort, as MySQL does.
- **`CREATE PROCEDURE` and `CREATE TRIGGER` refuse what MySQL refuses** in a
  body: a syntax error (1064), a `SET` of a name that is neither declared nor
  a system variable (1193), an undefined condition (1319), and in a trigger
  `NEW` or `OLD` where the event has no such row or the table no such column
  (1363, 1362, 1054), and a statement that ends the transaction (1422) or
  returns rows (1415). What is stored already still runs as it did. A
  statement MySQL has and ElyraSQL does not is no error at `CREATE`; it
  fails when it runs, as before.
- **A `SET` of a system variable in a procedure takes effect** on the
  session, as in MySQL (`SET foreign_key_checks = 0`). It set a local variable
  of that name, so nothing happened. One ElyraSQL does not support is 1235
  there, as outside a procedure.
- **BEFORE DELETE triggers fire.** They were stored and never ran. `REPLACE`
  fires the DELETE triggers for the rows it replaces. **One with an SQL
  statement in it (`INSERT INTO log ...`) now refuses every DELETE from its
  table with 1235**, as BEFORE INSERT and UPDATE triggers do: look for them in
  `SHOW TRIGGERS` before upgrading, and make them AFTER DELETE or drop them.
- A trigger's event is the word after its timing. It was looked for in the
  whole text before `ON`, so a trigger named `log_insert` was read as one on
  INSERT whatever it was on. **A trigger created that way keeps the event it
  was stored with**: check `SHOW TRIGGERS`, and recreate it if it is wrong.
- `FOLLOWS` and `PRECEDES` in `CREATE TRIGGER` are 1235. The words were taken
  into the body, and every write to the table failed.
- The file format is unchanged. A procedure or trigger whose body uses the
  new statements fails when it runs on an earlier version.
- **A prepared statement is checked against the schema when it is prepared**,
  by SQL `PREPARE` and `COM_STMT_PREPARE`, as in MySQL: one that names a table
  or column that does not exist (1146, 1054), or a table the account may not
  use (1142), is refused then, not at its first `EXECUTE`. Code that prepares
  a statement before it creates the table must create the table first. DDL
  and `SHOW` statements are prepared as before.
- A result column that holds a parameter is named by its text, `?` in it, as
  in MySQL (`SELECT ?` has a column `?`), not by the value sent. Code that
  read such a column by the value's name should give it an alias.
- A function that does not exist is error 1305 (was 1235). 1235 is now for a
  function that MySQL has and ElyraSQL does not.
- Nothing changes on disk.
- Statements that ran and are now refused, as in MySQL: an INSERT that names
  a column twice (1110; the last value was kept), `INSERT ... SELECT` into a
  generated column (3105; the value was ignored), and `INSERT ... SELECT`
  with another number of columns whose query has no row (1136).
- A view, derived table or CTE with a column list of another length than its
  query is 1353 (it was 1105), and `CREATE TABLE t (a INT, b INT) AS SELECT
  1` is refused (1235).
- `GROUP BY ... WITH ROLLUP` over a query without an aggregate gives one
  grand-total row, not one for each row of the table, and none for an empty
  table. The totals of `MIN(g)`, `SUM(g)` and other aggregates of a grouped
  column were NULL, and are the totals. See Fixed.

### Added

- **Window functions over any FROM**: a derived table (a `UNION` too), a CTE,
  a view, a join, `information_schema` and none, with `WHERE`, grouping,
  `HAVING`, `WITH ROLLUP`, `DISTINCT`, `ORDER BY`, `LIMIT`, named windows and
  subqueries. `ROW_NUMBER()`, `RANK()`, `LAG()` and the rest were an unknown
  function (1235) there.
- `PERCENT_RANK` and `CUME_DIST`, and `BIT_AND`, `BIT_OR`, `BIT_XOR`, `STD`, `STDDEV`,
  `STDDEV_POP`, `STDDEV_SAMP`, `VARIANCE`, `VAR_POP`, `VAR_SAMP` and
  `JSON_OBJECTAGG` with `OVER`.
- `RANGE` frames with an `INTERVAL` distance over a `DATE`, `DATETIME` or
  `TIME`.
- The `CASE` statement in stored programs, simple and searched, with 1339
  when no branch is true.
- `SIGNAL` and `RESIGNAL`, with MySQL's `SET` items, conditions, defaults and
  errors. A BEFORE trigger that signals refuses the write. `SIGNAL` works
  outside a stored program too.
- `GET [CURRENT|STACKED] DIAGNOSTICS`, for the statement and its conditions.
- Variables, control flow and handlers in triggers, and subqueries in the
  `SET`, `IF` and other expressions of a procedure or an AFTER trigger.
- `CREATE PROCEDURE p() <statement>`, without `BEGIN ... END`.
- `information_schema.ROUTINES` has `ROUTINE_DEFINITION`, `SQL_DATA_ACCESS`,
  `SECURITY_TYPE` and `ROUTINE_COMMENT` as they were given, and `SHOW
  PROCEDURE STATUS` the last two.
- **`RENAME USER a TO b [, c TO d]`.** Password, lock, grants at every level,
  roles and default roles follow the account, in one write that is replicated
  like the other account statements. All pairs are renamed or none: 1396, or
  3532 for a role that is granted to someone. An account configured at
  startup is refused (1235). The renamed account's open sessions hold
  nothing from their next statement, as after `DROP USER`, and a view keeps
  the definer it was created with (warning 4005).
- **`SHOW CREATE USER`**, for one's own account, and for others with a global
  SELECT (1044 otherwise). The password hash is shown only to an account
  that also has ADMIN; others see `<secret>`.
- `COLLATION()`, `CHARSET()` and `COERCIBILITY()`.
- The ODBC forms `{d '...'}`, `{t '...'}`, `{ts '...'}` and `{fn ...}`.
- `PREPARE` of `SELECT ... INTO @v`, which was a syntax error.
- **Comparisons of rows**: `(a, b) = (1, 2)`, `<>`, `<`, `<=`, `>`, `>=`,
  `<=>`, `ROW(a, b)`, rows of rows, and a row against a subquery's (`(a, b)
  = (SELECT x, y ...)`), in any clause, with parameters, and in `CHECK` and
  views; they were 1235. Columns are compared from the left with MySQL's
  NULL logic, each by its own collation. The equality of two rows uses an
  index or the primary key. `= ANY`, `= SOME` and `<> ALL` over a subquery
  are `IN` and `NOT IN`. Another number of columns is 1241, at `PREPARE` too.
- **`GROUP BY` a subquery**, correlated or not, by its alias, its position
  or written out; it was 1235. `ONLY_FULL_GROUP_BY` reads it as MySQL does.
- `CREATE VIEW v (a, b) AS` a query with a `*` or a `UNION`.

### Fixed

- **`COALESCE`, `IFNULL`, `IF` and `CASE` over mixed types ended the
  connection.** The result column took the type of the first value, and a
  later value of another type could not be sent: `COALESCE(d, dt)` over a
  DATE and a DATETIME, or `IFNULL(n, 'none')`, lost the connection
  mid-result. In other cases the value came through unconverted. These,
  `GREATEST` and `LEAST` now have one type for all arguments by MySQL's
  rules, over both protocols, in expressions over aggregates, over no rows,
  and in `CREATE TABLE ... AS SELECT` and views.
- **`GREATEST` and `LEAST` with a date** compare as dates and answer in a
  date's form: `LEAST(d, '2024-1-5')` is `2024-01-05`.
- **`NOW(6)` and the other clock functions with a precision** read the clock
  anew for every row and ignored `time_zone`, as did `SYSDATE()` and
  `DEFAULT CURRENT_TIMESTAMP`. They read the statement's instant in the
  session's zone (`SYSDATE()` the clock), send exactly `n` digits, and refuse
  a precision over 6 with 1426.
- **A `DATETIME(n)` or `TIME(n)` read as text** has its `n` digits:
  `CONCAT(dt3, '')` ends in `.125`, not `.125000`, and `dt3 LIKE '%.125'`
  matches.
- **A computed column over no rows** has its type, not VAR_STRING.
- **`SUM(DISTINCT text)` and `AVG(DISTINCT text)`** count `'1'` and `'1.0'`
  once, as the same number.
- **Wrong result**: an aggregate with `OVER` over anything but one table ran
  without its `OVER`: `SELECT id, COUNT(*) OVER () FROM (SELECT * FROM t) q`
  gave one row. No path reads an aggregate and leaves its window out any
  more: it computes the window or refuses the statement.
- **Wrong result**: a join that looks up a table's rows by an index lost those
  whose key has another type than the column: `u.id = q.rn` where `u.id` is
  an INT and `rn` a BIGINT UNSIGNED, a DECIMAL, a DOUBLE or a
  `ROW_NUMBER()`, `u.id = t.s` where `s` is text, and a DATE beside a
  DATETIME. An index is used where the value has one key in it (`'7'` for an
  INT); the rows are compared otherwise.
- **Security**: an account with SELECT on some columns of a table could sort
  by the others in a window (`RANK() OVER (ORDER BY secret)`) or in
  `GROUP_CONCAT(id ORDER BY secret)`, whose result gave their order away. It
  is 1143, as in MySQL.
- Window functions have MySQL's column types: `ROW_NUMBER`, `RANK`,
  `DENSE_RANK` and `NTILE` are BIGINT UNSIGNED and never NULL, and `LAG` and
  `LEAD` have the common type of the value and the default, also in a view.
- A window function where MySQL allows none (`WHERE`, `GROUP BY`, `HAVING`,
  `ON`, `UPDATE ... SET`, a generated column) is 3593, and a wrong window
  definition has its own error (3579-3589, 3591, 3594-3596).
- `NTILE(0)`, `NTH_VALUE(x, 0)` and a negative or NULL row count are 1210 or a
  syntax error, as in MySQL; they were taken for another number. `DISTINCT`
  and `IGNORE NULLS` in a window function, which were ignored, are 1235.
- **Wrong result**: a procedure's local variable passed as an `OUT` or `INOUT`
  argument (`DECLARE x INT; CALL p(x);`) gets the value. It stayed as it was,
  without an error. Such an argument that is no variable is 1414 there too.
- A `CALL` that fails returns the result sets of the statements before, and
  then the error, as MySQL does, over both protocols. It returned the error
  alone.
- An AFTER trigger that fails undoes the statement that fired it, and what
  the triggers before it wrote. The rows stayed.
- Handlers are chosen as in MySQL: by the innermost block, and in it an error
  code before an SQLSTATE before a class. A warning of a statement that
  succeeds, and an error in an `IF`, `WHILE` or `CASE` condition, reach them.
- `ROW_COUNT()` between a procedure's statements and after a `CALL` is
  MySQL's.
- `SHOW CREATE PROCEDURE` writes the characteristics as MySQL does.
- A statement after a `CREATE PROCEDURE` or `CREATE TRIGGER` in one query
  runs. The whole text was taken as the routine's.
- `PREPARE` and `COM_STMT_PREPARE` of a statement over a missing table or
  column, or a table the account may not use, succeeded; see Upgrading. The
  check costs a few microseconds for each prepare, and a `SELECT`'s first
  execution does not repeat it.
- `PREPARE` and `COM_STMT_PREPARE` refused (1055, since 1.13.37) a query over
  a join that groups by a select alias which is also the name of a column of
  two of its tables (`SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON ... GROUP
  BY c`). The same query ran when it was sent as text.
- `CURRENT_USER()` in a view whose definer matched another host's account
  (`'app'@'10.0.0.1'` running as `'app'@'%'`) is that account, not the
  definer as written; and `CREATE VIEW` takes `CURRENT_USER` without
  parentheses (it was 1054).
- Names in errors as MySQL writes them: `Unknown column 't.nope' in 'field
  list'` (had the database in it, or no clause), `Unknown database 'x'`,
  1051 for `SELECT x.*` of an unknown table (was 1235), `Unknown table 'x' in
  MULTI DELETE`. An unknown column or function is reported before 1055.
- `SELECT *, id FROM t` and any other column beside a bare `*` over one
  table: the column was left out of the result.
- `ORDER BY s / COUNT(*)` and `ORDER BY s * -1`, where `s` is a select-list
  alias, over a grouped join (1054).
- An alias beside a `*` that is also a column's name: `SELECT t.*, id + 1 AS
  id FROM t ORDER BY id` sorts by the item, and `SELECT t.*, COUNT(*) AS id
  FROM t GROUP BY id` groups by the column with warning 1052 (both were
  1052).
- `HAVING` reads a column the select list has behind an alias: `SELECT
  u.t_id AS tid ... GROUP BY tid HAVING t_id > 1`, `HAVING u.t_id > 1` and
  `GROUP BY 1` (1054). Where another item had the column's name as its alias
  (`SELECT n AS t_id, t_id AS k FROM u HAVING u.t_id > 3`), `HAVING` tested
  that item, and gave the wrong rows.
- A subquery in `HAVING`, `WHERE` or the select list over a table of the
  outer query's name reads the outer column its own `HAVING` names
  (`(SELECT COUNT(*) FROM t WHERE g = 1 HAVING COUNT(*) > t.id)`; 1054).
- A subquery that names a column of the outer table without its table
  (`SELECT (SELECT MAX(n) FROM u WHERE t_id = g) FROM t`) where the outer
  query reads one table (1054).
- `WITH ROLLUP`: a column of the select list spelled another way than in
  `GROUP BY` (`g` and `t.g`), under an alias of its own, or from a `*`, kept
  a value on the rows it is rolled up in; an aggregate of a grouped column
  was NULL there; `GROUP BY g, g` made NULL of a group; `GROUPING(t.g)` with
  `GROUP BY g` was refused.
- `INSERT ... SELECT` with another number of columns is 1136 in every shape
  (some were 1105), also at `PREPARE`.
- `PREPARE` gives the errors of the names in `GROUP BY`, `HAVING` and `ORDER
  BY` (1052, 1054, 1056), and no 1055 for a name it had not resolved.

## [1.13.37] - 2026-12-21

Accounts with hosts, as in MySQL, and five security fixes for released
versions: a dropped account's open sessions, a `caching_sha2_password` login
race, a view whose definer was dropped, account names with `::`, and an
empty user name. `ONLY_FULL_GROUP_BY` is checked at `PREPARE`; `GROUP BY`,
`HAVING` and `ORDER BY` resolve names as MySQL does; an interval over text is
text; stored procedures, `LOCK TABLES` and `LOAD DATA` answer MySQL's error
codes, and two ways a procedure could crash the server are gone.

### Upgrading

- A 1.13.36 database opens in 1.13.37 without conversion. No configuration
  changes are needed, but read the notes below: accounts gain a host, some
  account statements that used to be accepted are refused, and procedure code
  that MySQL refuses now fails here too. **Do not downgrade** once an
  account at a host other than `%` or a locked account exists (see below).
- Accounts are `'name'@'host'`, as in MySQL. Every existing account reads
  as `'name'@'%'`, with no file conversion, and logs in from any host as
  before; a role created by 1.13.35 keeps its host. An account created at
  another host (`CREATE USER 'u'@'localhost'`) is a separate account, and a
  login uses the most specific account whose host matches the client.
  Statements that named a user with a host other than `%`
  (`GRANT ... TO 'u'@'localhost'`, `DROP USER 'u'@'localhost'`) used to
  reach `'u'@'%'`; they now name `'u'@'localhost'`, which must exist
  (1410, 1396, 1141, 1133 otherwise, as in MySQL).
- A loopback client is `localhost`, as MySQL resolves it: `USER()` and the
  1142/1143 errors say `u@localhost` where they said `u@127.0.0.1`. A
  client that reaches the server through a proxy or tunnel on the same
  machine connects from the loopback, so it matches `'u'@'localhost'`
  accounts whatever its real address.
- A view runs as the account its `DEFINER` matches, as in MySQL: the
  account of that name a login from the definer's host would use, so
  `` DEFINER=`app`@`localhost` `` (as mysqldump writes it) runs as
  `'app'@'localhost'`, or as `'app'@'%'` when there is none. **A view whose
  definer matches no account -- dropped, or never created -- is refused**:
  1449 for an administrator, 1045 for anyone else, as in MySQL. It used to
  read everything. A view whose definer is an account configured at
  startup (`--user`, `--auth`) reads everything, as before, and so, on a
  server started with no account configured, does one whose definer is
  `root` when no stored account matches it (ElyraSQL's own administrator,
  which procedures and triggers run as). On a server with `--user` or
  `--auth`, `root` is a name like any other: **a view with `DEFINER=root`
  and no stored `root` account to match is refused** there -- recreate it
  with a definer that exists. Recreate a view whose definer you dropped,
  with `DEFINER` naming an account that exists.
- **The open sessions of a dropped account hold nothing** from their next
  statement: they read and write no table -- also once an account of the
  same name and host is created again, which is another account (each
  account records an instance when it is created; a session is bound to
  the one it logged in to). MySQL keeps a dropped account's global
  privileges in its open sessions until they end, and gives them the
  privileges of an account created again under the name; ElyraSQL does
  neither. Sessions of accounts configured at startup, and of the
  administrator of a server that had no accounts when they logged in,
  keep their tier, as before.
- `CREATE USER` and `CREATE ROLE` refuse the name of an account
  configured at startup (`--user`, `--auth`), at any host (1235): every
  login by that name uses the startup account, so a stored user would
  never log in, its grants and lock would be the startup account's, and a
  role's grants would reach it (`CREATE ROLE boot; GRANT ALL ON *.* TO
  boot` gave a read-only startup account `boot` every privilege). The
  server logs a warning at start for a stored user or role that already
  shares such a name; drop it, or configure the startup account under
  another name.
- With the password policy on (the default), `IDENTIFIED WITH
  mysql_native_password AS ''` -- no password -- is refused as
  `IDENTIFIED BY ''` is, and so is the hash of the empty password. The hash
  of a weak but non-empty password cannot be checked, and is accepted.
- `CREATE USER`, `ALTER USER` and `SET PASSWORD` refuse the clauses
  ElyraSQL does not carry out (1235) where they used to be accepted and
  ignored, or worse: `PASSWORD EXPIRE`, `REQUIRE SSL`, resource limits,
  `FAILED_LOGIN_ATTEMPTS`, `COMMENT`, `DEFAULT ROLE`, `IDENTIFIED BY RANDOM
  PASSWORD`, `TO RANDOM`, plugins other than `mysql_native_password` and
  `caching_sha2_password`. MySQL 5.7's `IDENTIFIED BY PASSWORD '*hash'`
  and `= PASSWORD('pw')`, and `IDENTIFIED BY` with no password, are syntax
  errors (1064), as in MySQL 8.4. A script that used them needs editing.
  The defaults `SHOW CREATE USER` writes (`REQUIRE NONE PASSWORD EXPIRE
  DEFAULT ACCOUNT UNLOCK ...`) are accepted.
- `CREATE USER` and `CREATE ROLE` refuse a name with `::` in it or ending
  in `:` (1235). An account an earlier version created with such a name
  keeps working, and the server logs a warning for it at start: its grants
  are stored under keys another account can read as its own. Drop it and
  create it under another name.
- `--user ''` and `--auth ':password'` are refused at start.
- **Downgrading below this version is unsupported, and unsafe**, once an
  account at a host other than `%`, a locked account, or a view whose
  definer names such an account exists. An older version opens the file,
  but it ignores account locks, and it reads a view whose definer is
  `'rep'@'localhost'` as having no stored account -- so that view reads
  every table. Accounts at `%` and their views are stored as before, with
  one more key per account (its instance), which an older version ignores
  and leaves behind when it drops the account. To downgrade, first drop the
  accounts at other hosts and the views they define, and unlock the locked
  accounts.
- A stored procedure's DATE, DATETIME, TIMESTAMP and TIME parameters and
  variables now hold their type. In strict SQL mode an invalid value set to
  one (`CALL p('2024-02-30')`, `SET d = 'garbage'`, a DEFAULT of
  `'0000-00-00'` with `NO_ZERO_DATE`) fails with 1292, as in MySQL; it was
  accepted as text. Without strict mode it is converted with a warning, as a
  column converts it.
- Stored procedures, `LOCK TABLES` and `LOAD DATA` answer MySQL's error
  codes where they answered 1105 (or a syntax error, or nothing): a
  cursor that is not open is 1326, a `LOAD DATA` file that is missing 29
  (2 with `LOCAL`), a row of it with too few or too many fields warning
  1261 / 1262, an `INSERT` with the wrong number of values 1136. A client
  that matched 1105 for these sees the MySQL code.
- Code that ran on 1.13.36 and now fails, as it does in MySQL:
  - `CREATE PROCEDURE` of a name that exists is 1304; it replaced the
    procedure. Drop it first, use `CREATE PROCEDURE IF NOT EXISTS` (a note
    1304 when it exists), or `CREATE OR REPLACE`, which still replaces it.
  - A procedure that calls itself, directly or through another, is 1456
    unless `@@max_sp_recursion_depth` allows it: by default 0, so any
    recursion is refused. Set it (up to 255) for the session, or with `SET
    GLOBAL` for new sessions.
  - A `FETCH` past the last row with no NOT FOUND handler is error 1329; the
    procedure went on with its variables unchanged. A `SELECT ... INTO`
    that finds no row stays warning 1329.
  - A `SQLWARNING` handler no longer takes errors, and a handler `FOR 1062`
    or `FOR SQLSTATE '23000'` no longer takes other errors: an error no
    handler names ends the procedure. Name the condition, or use
    `SQLEXCEPTION`.
  - A nested `BEGIN ... END` in a procedure no longer commits the caller's
    open transaction: it ran as the statements `BEGIN` and `END`, so
    `BEGIN; CALL p(); ROLLBACK` kept what `p` wrote after the block. Now the
    ROLLBACK undoes it, as in MySQL.
  - `CREATE TRIGGER` of a name that exists is 1359 and `DROP TRIGGER` of a
    missing one 1360; the first replaced the trigger, the second was 1105.
    `CREATE TRIGGER IF NOT EXISTS` keeps the trigger that exists (note
    4099); it replaced it too.
- `CREATE PROCEDURE` checks the body as MySQL does and refuses what MySQL
  refuses: a duplicate variable, cursor, condition, handler or parameter, a
  declaration out of order, an undefined cursor, condition or label,
  `RETURN`, and `LOCK TABLES`, `USE`, `LOAD DATA` or routine DDL in the
  body. A procedure created before is not checked again.
- `CALL` needs as many arguments as the procedure has parameters (1318) and
  a variable for each OUT or INOUT one (1414).
- A nested `BEGIN ... END` in a procedure is a block, as in MySQL: what it
  declares ends with it, `LEAVE label` and an EXIT handler declared in it end
  it, not the procedure. It used to run as the statements `BEGIN` and `END`,
  which started and committed a transaction. A handler's `BEGIN ... END`
  action runs when the handler does; its statements used to run where the
  handler was declared.
- Under `LOCK TABLES`, `TRUNCATE`, `DROP TABLE`, `ALTER TABLE`, `CREATE` /
  `DROP INDEX` and `RENAME TABLE` need the table locked `WRITE` (1099,
  1100), `CREATE TABLE` is 1100 and `CREATE VIEW` 1192, and a procedure's
  statements use only the locked tables, as in MySQL; these ran. `START
  TRANSACTION` releases the table locks (not `FLUSH TABLES WITH READ
  LOCK`).
- `LOAD DATA LOCAL` and `LOAD DATA ... IGNORE` make errors in the data
  warnings, and `REPLACE` replaces duplicates, as in MySQL; both keywords
  were ignored.

### Added

- **Accounts with hosts.** `CREATE USER`, `DROP USER`, `ALTER USER`,
  `SET PASSWORD`, `GRANT`, `REVOKE`, `SHOW GRANTS`, `CREATE ROLE`,
  `DROP ROLE`, `SET ROLE`, `SET DEFAULT ROLE`, `CURRENT_USER()`,
  `mysql.user`, `mysql.role_edges`, `mysql.default_roles`, view definers
  and the privilege errors name an account by name and host. `'u'@'%'` and
  `'u'@'localhost'` are two accounts with their own passwords, privileges
  and roles, and so are two roles of one name. A host is lower-cased, and a
  missing host is `%`. A login picks the account as MySQL 8.4 does: of the
  accounts with the user's name, the one with the most specific host that
  matches the client -- an IPv4 address, then a netmask
  (`10.0.0.0/255.0.0.0`, `10.0.0.0/8`), then a name, then patterns by how
  late their first `%` or `_` comes, `%`, and the empty host -- and only its
  password. The client is `localhost` when it connects over the loopback,
  and otherwise its address (ElyraSQL resolves no names). `CURRENT_USER()`
  is `u@localhost` for that account; 1044, 1045 and 3530 name the account,
  1142 and 1143 the client, as in MySQL. A refused login is
  `Access denied for user 'u'@'localhost' (using password: YES)`.
- **`ACCOUNT LOCK` and `ACCOUNT UNLOCK`** on `CREATE USER` and `ALTER
  USER`. A locked account's login is refused after its password is checked,
  as in MySQL: the right password is 3118 (`Access denied for user
  'u'@'localhost'. Account is locked.`), a wrong one 1045.
  `mysql.user.account_locked` shows it. A role is a locked account: logging
  in as one is 3118 too, where it was 1045.
- `IDENTIFIED WITH mysql_native_password AS '*...'`, as mysqldump writes an
  account, keeps its password: ElyraSQL stores the same digest. A hash of
  another form is MySQL's 1827. `IDENTIFIED WITH caching_sha2_password BY
  'pw'` sets the password.
- `ALTER USER a IDENTIFIED BY ..., b IDENTIFIED BY ...` changes every
  account named, or none (1396). `ALTER USER IF EXISTS` (note 3162 for an
  account that does not exist).

### Fixed

- **Security: the open session of a dropped account read every table**
  (since 1.12.0, through 1.13.36). An account dropped while connected kept
  its session, and the session now found no stored record: a missing record
  was taken for the `Read` tier with its global `SELECT`, so an account
  with no grants read every table once dropped. One with a global write
  privilege (`GRANT INSERT ON *.*`) kept its tier, and the per-privilege
  check skipped it as an account configured at startup: it updated and
  deleted rows in every table. Such a session now holds nothing (see
  Upgrading), and a missing record grants nothing anywhere a privilege is
  derived from one. Nor does an account created again under the same name
  and host give an old session back what it had, or its own grants.
- **Security: a `caching_sha2_password` login could get a session with no
  account, which reads everything** (since 0.9.9, with
  `ELYRASQL_AUTH_PLUGIN=caching_sha2_password`). A login with no password
  to an account that had none was let in if the password check failed but
  an earlier look had found the account needed no password: given a
  password, or dropped, in between, the login answered OK without setting
  an account, and the session read every table (`CURRENT_USER()` was
  `root@%`). `COM_CHANGE_USER` took the same path. Only a password check
  that succeeds lets a client in now, and a session is never built without
  the account its login set: the server refuses it (1045) whatever the
  protocol layer concluded.
- **Security: a view whose definer was dropped read every table** (since
  1.12.7). Its definer was no stored account, which was taken for an
  account configured at startup. It is 1449 or 1045 now, as in MySQL --
  `DEFINER=root` included, on a server with `--user` or `--auth`.
- **Security: account names with `::` shared their grants** (since 0.5.0).
  `CREATE USER 'k::b'` and a grant to it on `secret` let `'k'` read a table
  named `b::secret`, and `DROP USER 'k'` deleted `'k::b'`'s grants. Such
  names are refused now (see Upgrading).
- **Security: an empty user name logged in as the server itself.** With an
  anonymous account stored (`CREATE USER ''`, accepted until now), a client
  that sent an empty user name and that account's password was let in, and
  its session ran with no account: it read every table, whatever its
  grants. ElyraSQL no longer creates anonymous accounts and never logs in
  as one: when the account MySQL would pick is anonymous, the login is
  refused (1045) rather than tried as a less specific account. `--user ''`
  and `--auth ':pw'` configured such an administrator at startup; they are
  refused.
- **Account clauses that did something else.** `ACCOUNT LOCK` and
  `PASSWORD EXPIRE` were ignored, so the account still logged in;
  `IDENTIFIED BY RANDOM PASSWORD` set the password `RANDOM`, `IDENTIFIED BY
  PASSWORD '*hash'` the password `PASSWORD`, `IDENTIFIED WITH
  mysql_native_password AS '*hash'` and `SET PASSWORD ... TO RANDOM` the
  empty password, `= PASSWORD(CONCAT('a','b'))` the password `a`, and
  `ALTER USER u IDENTIFIED BY` (nothing after) or `ALTER USER u ACCOUNT
  LOCK` the empty password; `ALTER USER a ..., b ...` changed only `a`.
  Each is carried out or refused now (see Added and Upgrading).
- `GRANT ... TO` an account that does not exist is 1410, `REVOKE ... FROM`
  one 1141, `ALTER USER` 1396 and `SET PASSWORD FOR` 1133, with MySQL's
  text; they were 1105. 1141 has MySQL's SQLSTATE, 42000.
- `ONLY_FULL_GROUP_BY` checks a prepared statement when it is prepared, as
  MySQL 8.4 does: `PREPARE s FROM 'SELECT a, b FROM t GROUP BY a'` and a
  binary-protocol `COM_STMT_PREPARE` of the same text fail at once with
  1055 (1140, 3065) and MySQL's text, where the statement used to be
  prepared and refused only at `EXECUTE`. A `?` is no constant there, as in
  MySQL: `WHERE b = ?` determines no `b`, and `GROUP BY ?` groups by no
  column. A statement keeps the sql_mode it was prepared under: prepared
  without the mode it runs after `SET sql_mode` turns it on (it was refused),
  and it is checked again, under the mode of that `EXECUTE`, only when a
  table or view it reads was changed (`ALTER TABLE`, `CREATE INDEX`, `CREATE
  OR REPLACE VIEW`, a table dropped and a view created in its place, a
  temporary table that hid it dropped), when MySQL prepares it again. A `PREPARE` in a stored
  routine is checked under the routine's mode, and a handler for 1055 catches
  it. An account that may not read the table still gets its privilege error
  at `EXECUTE`, and no column name at `PREPARE`.
- `GROUP BY c`, where `c` is a select-list item's name and a column of two
  relations of a join (`SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ...
  GROUP BY c`), failed with 1105 (`ambiguous column`), or 1055 under
  `ONLY_FULL_GROUP_BY`. It groups by the item, as in MySQL: an aggregate
  there is 1056, and with no item by the name (or only a column with it
  behind an alias) it is 1052, `Column 'c' in group statement is
  ambiguous`. The one column a `USING` or `NATURAL` join makes of two is
  read the same way, where the join's column used to be taken. Inside an
  expression of `GROUP BY` or `ORDER BY` (`c + 1`, `SUM(c)`), and inside an
  aggregate in `HAVING`, such a name is 1052 for the clause instead of
  1105 (1235 in `HAVING`), unless the expression is a select-list item's
  (`SELECT t1.c + 1 ... GROUP BY c + 1`), which it then is, as in MySQL. `HAVING c` with two
  different columns `c` in `GROUP BY` is 1052 where it ran, and with
  nothing by the name in the select list or `GROUP BY`, two relations
  having it, 1054 instead of 1052. `GROUP BY (c)` and `ORDER BY (c)` read
  the name as `GROUP BY c` and `ORDER BY c` do (`SELECT a AS c FROM t
  ORDER BY (c)` sorted by the column `c`). Where the table's column is
  taken over an item by its name (`SELECT t2.b AS a ... GROUP BY a`),
  MySQL's warning 1052 is given, in `group statement` or `having clause`.
- `HAVING t1.c > 1` of a column `GROUP BY` names that the select list does
  not have (`SELECT COUNT(*) FROM t1 GROUP BY t1.c HAVING t1.c > 1`) failed
  with 1054 over a table, a join, a view or a derived table; and `HAVING c`
  where two relations of a join have `c` and `GROUP BY` names one of them
  was 1052. Both read that column, as in MySQL.
- An aggregate in `HAVING` that the select list does not have, over a join
  (`SELECT t1.c FROM t1 JOIN t2 ... GROUP BY t1.c HAVING MAX(t2.b) > 150`),
  failed with 1235 (`unknown function: max`) or 1054. It is computed over
  the group, as over one table.
- A column in `HAVING`, outside an aggregate, that neither the select list
  nor `GROUP BY` has is 1054, `Unknown column 't2.c' in 'having clause'`,
  as in MySQL with `ONLY_FULL_GROUP_BY` or without. `SELECT t1.c, COUNT(*)
  FROM t1 JOIN t2 ... GROUP BY t1.c HAVING t2.c > 1` returned rows, read
  from the select list's `t1.c`; others gave the 1054 with another text.
  `SELECT t1.c AS x FROM t1 HAVING t1.c > 1` reads the item, where it was
  1054.
- A name two relations have in the select list, in `WHERE` or in `ON`
  (`SELECT t1.a FROM t1 JOIN t2 ON t1.id = t2.id WHERE c > 0`) is 1052,
  `Column 'c' in where clause is ambiguous` (`field list`, `on clause`),
  as in MySQL, where it was 1105; in the `WHERE` of a multi-table `UPDATE`
  or `DELETE` too.
- `ORDER BY t.id` beside `t.*` in a grouped query (`SELECT t.*, COUNT(x.id)
  AS n FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY t.id`, a
  common ORM shape) sorted by another column: the item's place in the
  select list was taken for its output column, which the `*` shifts. Any
  `ORDER BY` expression after a `*` is read at its output column now. And
  `ORDER BY c` or `HAVING c` beside a `*`, where an item that is not a
  column goes by `c` (`SELECT t.*, COUNT(*) AS c ... ORDER BY c`), reads the
  item as MySQL does, where it was 1052.
- A subquery's `HAVING name` that neither its select list nor its `GROUP
  BY` has reads the query around it, as in MySQL, even where the
  subquery's FROM has a column by the name; 1054 where no query around has
  it. `SELECT t.id, (SELECT MAX(v) FROM x GROUP BY t_id HAVING t_id = id)
  FROM t` read `x.id` (the same value on every row), and `... IN (SELECT
  t_id FROM x GROUP BY t_id HAVING COUNT(*) > id)` failed with 1054.
- `SELECT t.status ... GROUP BY t.status WITH ROLLUP HAVING status = 1`
  failed with 1054: the rolled-up rows lost the item's name.
- An interval over an operand that is neither a date nor a time
  (`'2024-01-31' + INTERVAL 1 DAY`, `DATE_ADD(varchar_col, ...)`,
  `ADDDATE(20240131, 1)`, `TIMESTAMPADD(MONTH, 1, @v)`, `NULL + INTERVAL 1
  DAY`) is text, as in MySQL: a `STRING` column 29 characters wide with 31
  decimals, sent as text over the binary protocol too, and a `varchar(29)` in
  `CREATE TABLE ... AS SELECT`, grouped or `DISTINCT` too. It was a DATE or
  DATETIME, so binary-protocol clients read a date where MySQL sends a
  string. The text is the same as before, and in arithmetic the value is
  still its number (`+ 0` is `20240201`), as in MySQL. Over a DATE,
  DATETIME, TIMESTAMP or TIME column, and over a prepared statement's
  parameter, the type is unchanged. Such a column (`SELECT DATE_ADD(?,
  INTERVAL 1 DAY)`) is named as MySQL names it, with `?`; it was named with
  the bound value.
- The text is one value with the same text from elsewhere, as in MySQL:
  `UNION`, `INTERSECT` and `EXCEPT` with `'2024-02-01'`, `GROUP BY`,
  `DISTINCT` and `COUNT(DISTINCT)` over a derived table, a join on a derived
  table's column, `IN (SELECT ...)` and a join on the interval find them
  equal; they were a date and a text. Compared with text it is compared as
  text (`'2024-02-01 00:00:00' + INTERVAL 0 DAY = '2024-02-01'`, `BETWEEN`,
  `IN (...)` are false), and `ORDER BY` sorts it by its text. Out of a
  derived table with `LIMIT`, or a scalar subquery, `+ 0` is `2024`, as
  MySQL makes it of the text it wrote; out of a merged derived table it is
  still `20240201`.
- A stored procedure's DATE, DATETIME and TIME parameters and variables, and
  a trigger's `NEW` and `OLD` values, keep their type: an interval over one
  is a DATE, DATETIME or TIME, `CREATE TABLE ... AS SELECT` in a procedure
  declares `datetime`, `d + 0` is `20240131` and `NEW.t + INTERVAL 1 HOUR`
  is `11:00:00`. They were put into the statement as text. A
  DATETIME(n) or TIME(n) keeps its `n` fractional digits, and where
  `NO_ZERO_IN_DATE` is not set a DATE keeps a zero month or day
  (`'2024-00-10'`), as in MySQL.
- `SUM`, `AVG`, `STD`, `VAR_*` and `BIT_*` over an interval's text from a
  derived table, view or CTE read the interval's number, as MySQL does:
  `SUM(x)` over 2024-02-01 and 2024-02-29 05:06:07 is 20240249290808, a
  DOUBLE. `SUM` over a VARCHAR is a DOUBLE, as in MySQL; it was sent as
  text.
- An interval over `LAST_DAY()`, `DATE()`, `COALESCE()` or `CASE` of dates
  is a DATE in a grouped or aggregate query too (`LAST_DAY(MAX(d)) +
  INTERVAL 1 DAY`); it was text.
- `MAX(v) + INTERVAL 1 DAY` over a VARCHAR was typed DOUBLE, and its date
  could not be sent as one: the connection was dropped.
- A hex literal as an interval's amount (`INTERVAL 0x10 DAY`,
  `ADDDATE(d, 0x10)`, `TIMESTAMPADD(DAY, X'10', d)`) is its number, 16, as in
  MySQL; it was 0. Leading zero bytes count for nothing; more than eight
  bytes after them are 0, with warning 1292. A binary string amount is read
  as its text.
- `TIME + INTERVAL ... DAY_MICROSECOND` is a TIME (`35:01:01.500000`), as in
  MySQL; it was a DATETIME today.
- `CREATE TABLE ... AS SELECT` declares a TIME expression with fractional
  digits as `time(n)`; it was `time`.
- **A procedure calling itself, or a handler whose action failed, aborted
  the server.** Recursion went on until the stack overflowed; it is now
  bounded by `@@max_sp_recursion_depth` (1456). A handler was active while
  its own action ran, so an action that raised (`RESIGNAL`, a failing
  statement) called itself without end; the action's error now goes to the
  caller, as in MySQL.
- Stored procedures, by MySQL's codes and texts: `CREATE PROCEDURE` of an
  existing name 1304 (it replaced it); `CALL` with the wrong number of
  arguments 1318 (it bound what it had, or failed reading a missing
  parameter as a column); an OUT or INOUT argument that is no variable 1414
  (it ran and wrote the value nowhere); a routine of another database 1305
  (1049); `DROP PROCEDURE|FUNCTION IF EXISTS` of a missing one note 1305;
  `ALTER PROCEDURE|FUNCTION` of a missing one 1305 (1064). Cursors: open
  already 1325 (it started over), not open 1326 (1105 for FETCH, nothing
  for CLOSE), a FETCH into another number of variables 1328 (it ran), past
  the last row with no handler 1329 (it went on). At `CREATE PROCEDURE`:
  1313, 1330 to 1333, 1337, 1338, 1413, 1324, 1308, 1309, 1310, 1319, 1407,
  1327, 1314, 1303 and 1357 where MySQL raises them.
- `DECLARE a, b INT` declared one variable, named `a,`. `DECLARE c
  CONDITION FOR ...` and handlers for a named condition, `SQLSTATE VALUE
  '...'` and `SQLWARNING` (as its own condition) are read as in MySQL; a
  handler for a declared condition was a syntax error.
- `CALL p(CONCAT('a', 'b'))` split its argument at the comma inside it.
- A prepared `CALL` with `?` for an OUT or INOUT parameter returns the
  parameter: `EXECUTE s USING @a, @b` writes `@b`, and over the binary
  protocol the values come as a result set flagged `SERVER_PS_OUT_PARAMS`
  before the final OK, as MySQL sends them. The value was lost.
- `CREATE PROCEDURE IF NOT EXISTS p()` created a procedure named `IF`; it
  creates `p`, and is note 1304 when `p` exists.
- The label of a procedure's body is found when whitespace or a comment
  stands between it, its colon and `BEGIN` (`proc : BEGIN`, `main: --
  comment`), as in MySQL; `LEAVE proc` was 1308. A procedure or parameter
  whose name starts with `begin` (`begin_date`) no longer cuts the body
  there.
- While a handler runs, only the handlers of its own block are off, as in
  MySQL; an outer block's still take what the action raises. Its action
  reads and sets the variables of the scope it was declared in, not those
  of an inner block that declares the same names.
- `SET a = 1, b = a + 1` in a procedure made only the first assignment,
  with the rest read into its value; it makes each in turn.
- A prepared `CALL` sends its OUT parameters' result set only to a client
  that set `CLIENT_PS_MULTI_RESULTS`, and its procedure's result sets over
  the binary protocol only to one that set `CLIENT_MULTI_RESULTS` (1312
  otherwise), as MySQL does.
- A CASE expression in a procedure (`SET r = CASE WHEN a THEN 1 ELSE 2
  END`, `SELECT CASE ... END INTO x`, `IF CASE ... END = 1 THEN`) was cut
  into pieces at its THEN, ELSE and END, and the statement failed with 1064
  at CALL; it runs. The CASE
  statement is still not supported (1235).
- A procedure as mysqldump writes it, `/*!50003 CREATE*/ /*!50020
  DEFINER=...*/ /*!50003 PROCEDURE p() BEGIN ...; END */`, was split at the
  `;` in its body and failed with 1064; it is created.
- `SET GLOBAL max_sp_recursion_depth` (1064) and `SET max_sp_recursion_depth
  = DEFAULT` (1105) work; a value out of 0 to 255 is clamped with warning
  1292, `-1` too.
- `SIGNAL`, `RESIGNAL`, the `CASE` statement and `CREATE FUNCTION` are not
  supported; they are MySQL's 1235, not a syntax error (1064).
- `LOCK TABLES`: DDL on a table not locked `WRITE` ran (see Upgrading); a
  temporary table under `LOCK TABLES` was refused with 1100, and needs no
  lock, as in MySQL; `LOCK TABLES t READ, t AS a WRITE` was 1066; `LOCK
  TABLES ... READ` under `FLUSH TABLES WITH READ LOCK` released the global
  lock, which is now kept until `UNLOCK TABLES` while statements are checked
  against the table locks (1099, 1100), and `LOCK TABLES ... WRITE` or
  `CREATE TABLE` there is 1223; `SELECT ... FOR UPDATE` of a table locked
  `READ` is 1099.
- `LOAD DATA`: a file that cannot be opened is 29 (`File '...' not found
  (OS errno 2 - No such file or directory)`), with `LOCAL` 2 as the mysql
  client reports it, and one that cannot be read 2; these were 1105. A row
  with too few fields loads the rest of the columns' defaults with warning
  1261 for each missing field, and one with too many drops the extra with
  1262 -- errors in a strict load without `LOCAL` or `IGNORE` -- where the
  load failed with 1105. `IGNORE` before `INTO TABLE` was taken for `IGNORE
  n LINES`, so `IGNORE 1 LINES` after it loaded the header.
- `INSERT` with another number of values than columns is 1136 (`Column
  count doesn't match value count at row 1`), not 1105.
- `INSERT IGNORE` into a table with a primary key, `LOAD DATA LOCAL`
  included, takes the bulk-insert path when no row collides; a collision
  sends the rows the way they went before, which leaves it out.
- `INSERT IGNORE` leaves out a row without a parent with warning 1452, as
  MySQL does, and counts it in `Duplicates:`; it went silently. A row it
  leaves out for a CHECK constraint is counted in neither `Records:` nor
  `Duplicates:`, as in MySQL.

- The expression-depth guard (`ELYRASQL_MAX_EXPR_DEPTH`) was sized to the
  evaluator's frames of an earlier version, which had since doubled. A depth
  it let through could overflow a small stack (an embedded host's thread, or
  a server with the ceiling set near its 5000 maximum) and abort the process,
  where it should have been refused with "too deeply nested". A server with
  the defaults (2000 levels, 16 MiB worker stacks) was not at risk and
  refuses nothing new.

## [1.13.36] - 2026-12-21

One wrong join result fixed: a column comparison written with the right
side's column first.

### Upgrading

- A 1.13.35 database opens in 1.13.36 without conversion. No configuration
  changes are needed.

### Fixed

- A join whose condition compares a column of each side, written with the
  right side's column first (`t JOIN (SELECT x FROM s) d ON d.x > t.a`),
  compared the other way round: the nested-loop join's fast path swapped the
  operands without mirroring the operator, so `>` acted as `<`. LEFT, RIGHT
  and inner joins against a derived table or CTE returned wrong rows, or NULL
  where MySQL finds a match. `t.a < d.x` was not affected. Present since
  1.9.2 (#53).

## [1.13.35] - 2026-12-20

MySQL 8.4's default `sql_mode`, `ONLY_FULL_GROUP_BY` enforced, MySQL's
conversion warnings, roles with hosts, MySQL's privilege errors, the TEXT
byte limit, interval rounding and TIME arithmetic, outer aggregates in
subqueries and LIMIT operands as in MySQL. Security: `REPLACE` and `ON
DUPLICATE KEY UPDATE` no longer bypass DELETE and UPDATE privileges, and
the `mysql` grant tables are no longer readable by every account.

### Upgrading

- A plain `TEXT` column in a new or altered table holds 65,535 bytes: 1406
  in strict mode, cut with warning 1265 otherwise. Columns of existing
  tables keep no limit, and `SHOW CREATE TABLE` shows them as `LONGTEXT`,
  so a dump restores them without one. New spatial columns show as
  `point`, `geometry` and so on, and `CREATE TABLE ... SELECT` keeps a
  copied column's type.
- `REPLACE` needs INSERT and DELETE, and `INSERT ... ON DUPLICATE KEY
  UPDATE` needs INSERT and UPDATE, as in MySQL; INSERT alone used to be
  enough. A refused privilege is MySQL's 1142, 1143, 1227, 1044 or 1045
  with its text, not 1105. `mysql.user`, `mysql.db`, `mysql.role_edges` and
  `mysql.default_roles`, and another account's `SHOW GRANTS`, need global
  SELECT.
- A role granted to an account that is connected counts on that
  connection after `SET ROLE` or a new login, as in MySQL, and
  `COM_RESET_CONNECTION` keeps the active roles. Roles carry a host
  (`'r'@'%'`), which `SHOW GRANTS` and `CURRENT_ROLE()` show.
- Interval values are rounded as in MySQL (`INTERVAL 1.5 DAY` is two
  days, `INTERVAL 1.5 SECOND` keeps the half second), TIME arithmetic
  returns a TIME instead of NULL, a TIME read as a date is on the
  statement's date in the session time zone, and interval results carry
  MySQL's fixed digits.
- `ONLY_FULL_GROUP_BY` is now in the default `sql_mode`, as in MySQL 8.4,
  and enforced. A query that reads, outside an aggregate, a column that is
  neither grouped nor determined by the grouped columns now fails with 1055
  (`SELECT a, b FROM t GROUP BY a`), 1140 (`SELECT a, COUNT(*) FROM t`) or
  3065 (`SELECT DISTINCT a FROM t ORDER BY b`) where it used to run.
  Rewrite the query (group by the column, use `ANY_VALUE(b)` or an
  aggregate), or take the mode out of `sql_mode` for the session (`SET
  sql_mode = ''`, or `REPLACE(@@sql_mode, 'ONLY_FULL_GROUP_BY', '')`).
  Laravel with `'strict' => true` (its default) already sets the mode, and
  now gets MySQL's errors. A view is checked where it is used, as in MySQL.
- `@@sql_mode` and `@@GLOBAL.sql_mode` start as MySQL 8.4's default,
  `ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION`.
- Stored procedures and triggers now run under the `sql_mode` they were
  created with, not the caller's. One stored by 1.13.34 or older has no
  recorded mode and runs under that version's default,
  `STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION`, as it always has: a loose
  `GROUP BY` in it keeps working after the upgrade. To move one to the new
  default, recreate it from a session with that mode.
- The database file: a procedure's and a trigger's catalog record gains its
  sql_mode at the end, and a materialized view's under a key of its own.
  Records already stored are read as before; a new record is still read by
  1.13.34, which ignores the mode.
- The default `sql_mode` adds `NO_ZERO_IN_DATE`, `NO_ZERO_DATE` and
  `ERROR_FOR_DIVISION_BY_ZERO` (with `ONLY_FULL_GROUP_BY` above, it is
  MySQL 8.4's default). A strict INSERT or
  UPDATE now refuses a division by zero (1365) and a zero date or a date with
  a zero month or day (1292); `SELECT 1/0` is NULL with warning 1365. A client
  that sets `sql_mode` itself is unaffected. Rows already stored keep their
  values.
- In strict mode an INSERT, UPDATE, DELETE, `INSERT ... SELECT` or `CREATE
  TABLE ... SELECT` fails with 1292 where MySQL's does: a string that is not
  all a number read as one (`CAST('12abc' AS SIGNED)`, `'1x' + 0`), its
  `WHERE` included (`DELETE FROM t WHERE varchar_col = 5` over a value that
  is no number), and a string that is no date read as one. `IGNORE` keeps
  the warning.
- A DATE or DATETIME column compared with a constant string that is no date
  (`WHERE d = 'garbage'`) is error 1525, in a SELECT too, as in MySQL; it
  matched no row.
- A `DEFAULT` for a DATE or DATETIME that is no date, or a zero date the
  `sql_mode` refuses, is 1067 in strict mode.
- `LIMIT @v` (a user variable) is a syntax error (1064), as in MySQL; it
  used the variable's value. Use a prepared statement (`LIMIT ?`) or a
  routine's variable. `LIMIT -1`, `LIMIT '2'`, `LIMIT NULL`, `LIMIT 1+1` and
  the like are 1064 too, on the server and in the embedded API.
- A `LIMIT ?` value MySQL refuses is refused: on `EXECUTE` a string, decimal
  or float is 1210 and a negative number 1690; on the binary protocol a
  negative integer is 1690 and a float 1210. NULL is 0.
- An aggregate where its query takes none (`WHERE SUM(b) > 1`) is 1111, not
  1105.
- Queries with an outer query's aggregate in a subquery return MySQL's rows
  (`SELECT (SELECT SUM(t.b)) FROM t` is one row), and `GROUP BY c` over a
  merged derived table, view or CTE can group by the select list's `c`
  where it grouped by the relation's column.

### Fixed

- **Security: an account with only INSERT could REPLACE and update rows**
  (since 1.3.0). `REPLACE` deletes the row it replaces and `INSERT ... ON
  DUPLICATE KEY UPDATE` updates the row it collides with, yet INSERT alone
  let REPLACE run, and INSERT with SELECT let ON DUPLICATE KEY UPDATE run --
  rewriting rows the account had no DELETE or UPDATE for. As in MySQL,
  REPLACE (`... SELECT` too) now takes INSERT and DELETE, and ON DUPLICATE
  KEY UPDATE takes INSERT and UPDATE, refused before any row is written
  whether or not a row collides: 1142 naming what is missing (`DELETE`,
  `UPDATE`, `INSERT`, or both). The target's write privileges are checked
  before the tables a statement reads, as in MySQL (`REPLACE INTO t SELECT
  ... FROM s` names DELETE on `t` first). `ON DUPLICATE KEY UPDATE c =
  <literal>` no longer takes SELECT on the table; MySQL asks none for it.
- **`CREATE USER a ..., b ...` created only `a`** and answered OK. Every
  account named is created, each with its own password; the `IDENTIFIED`
  clause of one no longer runs on into the next. An account named twice in
  one `CREATE USER`/`CREATE ROLE`/`DROP USER`/`DROP ROLE` is MySQL's 1396,
  and the statement changes nothing; `CREATE ROLE 'r'@'localhost', 'r'@'%'`
  used to answer OK and keep only `'r'@'%'` (MySQL creates both; ElyraSQL
  holds one account per name, so it is 1396). `IF NOT EXISTS` / `IF EXISTS`
  raise MySQL's notes 3163 / 3162 for the accounts they pass over.
- **Account statements with comments, a newline or a trailing `;`**: `SHOW
  GRANTS;` on a read-only node (a replica or follower) was refused with
  "user management requires ADMIN privilege"; `/* c */ CREATE USER ...` and
  `GRANT\nSELECT ...` were syntax errors, and `SHOW /* c */ GRANTS` 1235.
  They run as the plain statement, as in MySQL. The query log's credential
  redaction recognises them the same way.
- **A role granted to a connected account is no longer active at once.**
  As in MySQL, a session's active roles are fixed when they are activated:
  at login (every role granted then, as with `activate_all_roles_on_login=ON`)
  or by `SET ROLE`. `SET ROLE ALL` and `ALL EXCEPT` activate the roles
  granted at that moment. A role granted later counts only after `SET ROLE`
  or a new login (`COM_CHANGE_USER` is one); `CURRENT_ROLE()` lists the same
  roles. A role revoked while active gives nothing from the next statement
  on, but is still listed. Privileges granted to or revoked from an active
  role apply at once. `COM_RESET_CONNECTION` keeps the active roles, as in
  MySQL; it used to activate every role again.
- **Roles have a host**, as in MySQL. `CREATE ROLE 'r'@'localhost'` makes
  `` `r`@`localhost` `` (hosts lower-cased, as MySQL stores them); `r` alone
  is `` `r`@`%` ``. `GRANT`/`REVOKE` of a role, `SET ROLE`, `SET DEFAULT
  ROLE`, `DROP ROLE`/`DROP USER`, privilege grants and `SHOW GRANTS FOR`
  must name a role with its host. `CURRENT_ROLE()`, `SHOW GRANTS`, the
  errors (1396, 3523, 3530, 1141) and `mysql.user` show it. Roles created
  before this are `@'%'`. `GRANT 'r'@'h' TO u` used to read `h` as a second
  role; an unknown role or grantee there is now 3523 (`Unknown authorization
  ID`), not 1105.
- **`GRANT ... TO 'u'@'host'` with a quoted host** was a syntax error ("invalid
  GRANT/REVOKE object scope") for privilege grants. `'u'@'%'`, `` `u`@`h` ``
  and `"u"@"h"` all work.
- **`SHOW GRANTS` shows MySQL's account form and the roles granted**:
  `` GRANT ... TO `u`@`%` `` (it was `TO 'u'`), and a line `` GRANT
  `r1`@`%`,`r2`@`h` TO `u`@`%` `` for the roles. A table grant was shown as
  `SELECT, INSERT, UPDATE, DELETE` whatever privileges it held; it shows them
  exactly. `SHOW GRANTS FOR` an unknown account, or a role with the wrong
  host, is 1141.
- **`SHOW GRANTS` for another account takes global SELECT** (MySQL asks
  SELECT on its `mysql` schema). Any account could list every account's
  grants. An account still sees its own: `SHOW GRANTS`, `SHOW GRANTS FOR`
  itself and `FOR CURRENT_USER`.
- **`mysql.role_edges` and `mysql.default_roles`** are readable, with MySQL's
  columns and hosts, by an account with global SELECT.
- **Security: `mysql.user` and `mysql.db` were readable by any account**
  (since 0.9.2). Never a password hash -- `authentication_string` has always
  been empty -- but every account's name and coarse privileges. They now take
  global SELECT, as in MySQL (1142 otherwise), however the query reaches
  them: subquery, UNION, CTE, join, EXPLAIN, a prepared statement. A view an
  administrator defines over them is read as its definer, as in MySQL.
- **Refused privileges answer with MySQL's codes and text**:
  - a table refused, 1142: `` INSERT command denied to user 'u'@'host' for
    table 't' ``, naming the privileges MySQL names (`INSERT, DELETE` for
    REPLACE, `DROP` for TRUNCATE, `DROP, ALTER` for RENAME, `INDEX`,
    `CREATE VIEW`, ...);
  - a column refused, 1143;
  - `CREATE USER`, `DROP USER`, `ALTER USER`, `CREATE ROLE`, `DROP ROLE`,
    `GRANT role`, `SET DEFAULT ROLE` for another account: 1227, naming
    MySQL's privilege;
  - `GRANT`/`REVOKE` on a table: 1142 naming what the caller lacks and GRANT;
    on `db.*`, 1044; on `*.*`, 1045, as MySQL answers;
  - `SET PASSWORD FOR` another account: 1044.

  These were 1105 with ElyraSQL's own text. The host is the client's, as
  `USER()` gives it (`127.0.0.1` where MySQL resolves `localhost`). A read-only
  node, and a session with no account (the MCP server's), keep the old text.
- A TIME plus or minus an interval (`TIME '10:00' + INTERVAL 1 HOUR`,
  `DATE_ADD(t, INTERVAL 90 MINUTE)`, `TIMESTAMPADD(HOUR, 1, t)`) was NULL. A
  time unit now gives a TIME (NULL with warning 1441 past ±838:59:59), and a
  date unit a DATETIME on today's date, as in MySQL.
- A single-unit interval value with a fraction is read as MySQL reads it:
  `INTERVAL 1.5 DAY` is two days (it was one), a DOUBLE rounds to the
  nearest even, and `INTERVAL 1.5 SECOND` / `'1.6' SECOND` keep their
  fraction (it was dropped). The same holds for `ADDDATE(d, n)` and
  `TIMESTAMPADD`; `TIMESTAMPADD(DAY, NULL, d)` and `ADDDATE(d, NULL)` are
  NULL (they returned `d`). Text that is not a whole number warns 1292, and a
  value MySQL cannot take (`'9223372036854775808' DAY`, `'1:2:3'
  MINUTE_SECOND`) is NULL with warning 1441.
- An interval's result has MySQL's type and fractional digits, and is sent
  with exactly those digits: `DATE '2024-01-01' + INTERVAL 1000000
  MICROSECOND` is `2024-01-01 00:00:01.000000` (a fraction was sent only
  when not zero, always with six digits), `dt + INTERVAL 1.5 SECOND` has one
  digit, and a column of NULLs keeps its TIME, DATE or DATETIME type.
- A TIME read as a date (`EXTRACT(YEAR_MONTH FROM t)`, `YEAR(t)`, `DATE(t)`,
  `TO_DAYS(t)`, `DATE_FORMAT(t, ...)`, `TIMESTAMPDIFF(DAY, t, dt)`) is today
  at that time; it was 1970-01-01. "Today" is CURDATE()'s date: the
  statement's, in the session time zone. A TIME compared with or combined
  with a DATETIME was on UTC's date, read from the clock at each use, so
  `SET time_zone = '+10:00'` put it on another day than `CURDATE()`.
- `EXTRACT(MICROSECOND ...)` and `EXTRACT(WEEK ...)` were NULL; `EXTRACT`
  of a negative TIME's hour, minute, second or microsecond is negative.
  `MICROSECOND()` and `TO_SECONDS()` were unknown functions.
- `WEEK(d)` and `WEEK(d, mode)` with an even mode, and `YEARWEEK(d)`, were
  one week off where the year starts late in the week (`WEEK('2024-01-01')`
  is 0, not 1).
- `TO_DAYS` of a date in January or February of year 0 was one less than
  MySQL's.
- `TIMESTAMPADD` and `TIMESTAMPDIFF` over a table failed with 1054
  (`unknown column: SECOND`). MySQL's `SQL_TSI_DAY`-style unit names work,
  and any other unit is 1064; it was NULL.
- A text query planned once for its shape named a column holding a temporal
  literal with its placeholders: `SELECT DATE '2024-01-01' + INTERVAL 1 DAY`
  was named `DATE '2024-01-01' + INTERVAL ?1 DAY`. A prepared statement's
  names show `?`, as in MySQL, and an alias the query wrote keeps its text
  (`` SELECT 7 AS `x ?1` `` is named `x ?1`).
- **A `TEXT` holds 65,535 bytes**, as in MySQL. A longer value is 1406 in
  strict mode and cut at a character boundary with warning 1265 outside it
  or with `IGNORE`; trailing spaces are cut with note 1265 in any mode. It
  was stored whole. A `text` column of a table created before this release
  is left unlimited, as ElyraSQL declared spatial columns, ENUM/SET (before
  1.13.34) and some `CREATE TABLE ... SELECT` columns `text` too, and a
  geometry's WKT can be longer: those tables keep working as they did. A
  TEXT added to such a table, or one a column is modified to, has the
  limit. A table without stored declarations (from before ElyraSQL stored
  them, or from `CREATE TABLE ... SELECT` before this release) has no
  length limits at all, as before: `ALTER ... MODIFY c TEXT` there neither
  cuts nor refuses its rows. `SHOW CREATE TABLE` shows such an unlimited
  `text` as `LONGTEXT`, so a dump restores its long rows; `SHOW COLUMNS`
  and `information_schema` still say `text`.
- **`TEXT(n)` is accepted** and is the smallest TEXT type that holds `n`
  characters, four bytes each in utf8mb4 (one with `CHARACTER SET latin1`):
  `TEXT(63)` is a `TINYTEXT`, `TEXT(64)` a `TEXT`, `TEXT(16384)` a
  `MEDIUMTEXT`, as in MySQL. It was a syntax error.
- **Spatial columns are declared as MySQL declares them**: `SHOW COLUMNS`,
  `information_schema.columns` and `SHOW CREATE TABLE` say `point`,
  `geometry`, `polygon`, `linestring`, `multipoint`, `multilinestring`,
  `multipolygon` and `geomcollection`, with NULL length, octet length,
  character set and collation. They said `text`, with a length of 65,535.
  `GEOMCOLLECTION` is accepted as the name of `GEOMETRYCOLLECTION`; it was
  1235.
- **`CREATE TABLE ... SELECT` keeps the declarations of the columns it
  copies**: a column taken as it is from a table (named, or through `*`,
  joins too) is declared as that column is -- `varchar(5)`, `longtext`,
  `int`, `datetime(3)`, `point`, `enum('x','yy')` -- and holds what it
  holds, as in MySQL. Every such column was `text`, `bigint`, `datetime`
  or `blob`, with no limit. An expression, and a column of a view, a
  derived table or a `UNION`, is declared by its storage type, as before.
  The rows are copied as they are: a value an earlier release stored past
  its column's declaration is not cut or refused. A DATETIME of a table
  without declarations leaves the copy without declarations, so its
  fraction is kept.
- Warnings MySQL raises and ElyraSQL did not, measured against MySQL 8.4.3:
  1292 for `CAST`/`CONVERT` of a string to SIGNED, UNSIGNED, DECIMAL, DOUBLE
  or FLOAT, for a string compared with a number (`'12abc' = 12`, `IN`,
  `BETWEEN`, `CASE`), read as a truth value or by a math function; 1105 when
  a CAST to SIGNED or UNSIGNED wraps around; 1264 with the value clamped for
  a CAST to a DECIMAL(M,D) too small (it was not clamped); 1292 `Incorrect
  datetime value` and `Truncated incorrect date value` from `CAST(... AS
  DATE)`, `DATE`, `YEAR`, `DATE_ADD` and the other date functions; 1292
  and 1525 for a date column compared with a string that is no date; 1411
  from `STR_TO_DATE`; 1264 (not 1265) for a date out of range outside strict
  mode; 3135 for a strict `sql_mode` without the three date modes. A
  constant compared with a column warns once a statement, as in MySQL.
- `CAST` reads a string as MySQL does: `CAST('1e3' AS SIGNED)` is 1, a
  number past the range saturates, `CAST('-12abc' AS UNSIGNED)` is
  18446744073709551604.
- `STR_TO_DATE` matches MySQL on formats it got wrong: a time-only format
  gives a TIME (`STR_TO_DATE('10:30', '%H:%i')` is `10:30:00`), a date-only
  one a DATE, a date that does not exist or text that does not match the
  format is NULL, spaces are skipped as MySQL skips them, `%r`, `%T`, `%j`
  and `%p` are read as MySQL reads them.
- `SET sql_mode = 'TRADITIONAL'` lists the modes it stands for, as MySQL
  does.
- A comparison stops at a NULL operand, as MySQL's does: the other operand
  is not read, so `UPDATE t SET ... WHERE d = DATE('garbage')` over rows
  whose `d` is NULL raises nothing and runs in strict mode. A DATE or
  DATETIME column is read first wherever it stands. A constant the planner
  reads ahead of the rows to look keys up raises no warning.
- A string from COALESCE, IFNULL, GREATEST or LEAST read as a number raises
  no warning, as in MySQL: `UPDATE t SET n = COALESCE('1x') + 1` runs in
  strict mode.
- `INSERT INTO t VALUES ()` and an INSERT that leaves out a DATE or DATETIME
  column whose default is the zero date store it under `NO_ZERO_DATE`, as
  MySQL does; a zero date written out is refused.
- TRUE, FALSE and a comparison's result are written to a DECIMAL or DOUBLE
  column as 1 and 0; they were refused with 1366.
- An ENUM or SET column compared with or computed with a number is its
  index, as in MySQL: `WHERE e = 1` is the first member, `e + 0` its
  position, a SET's bits; they were the text read as a number (0).
- `STR_TO_DATE` reads a week and a day of it (`%U`, `%u`, `%V`, `%v`, `%X`,
  `%x` with `%w`, `%W` or `%a`) as MySQL does:
  `STR_TO_DATE('202401 Monday', '%X%V %W')` is 2024-01-08.
- `YEAR`, `MONTH`, `DAY` and `QUARTER` of a number that is no date warn
  `Incorrect datetime value` (an error in a strict write), as in MySQL;
  `MONTH(20240015)` and `YEAR(0)` stay 0 without one.
- `DECIMAL(0)` is `DECIMAL(10,0)` in a CAST and a column, as in MySQL; a
  precision past 65 is 1426, a scale past 30 1425, and a scale past the
  precision 1427, in a CAST and in CREATE/ALTER TABLE. `CAST(5 AS
  DECIMAL(0))` was 0, `DECIMAL(256)` wrapped around.
- An interval's value that is not all a number (`INTERVAL '1x' DAY`,
  `ADDDATE(d, '3x')`, `TIMESTAMPADD(DAY, '2x', d)`) is error 1292 in a strict
  INSERT or UPDATE, as in MySQL; it was only a warning. `EXTRACT` of a
  compound unit warns as MySQL does: `Truncated incorrect time value` for
  text that is no time or has more after it (`EXTRACT(HOUR_MINUTE FROM
  '10:30x')`), `Incorrect datetime value` for `YEAR_MONTH` of text that is
  no date, an error in a strict write too; `EXTRACT(YEAR_MONTH FROM
  '2024-00-01')` is 202400 (it was NULL).
- A filter that storage evaluates on a thread of its own (an `ORDER BY ...
  LIMIT` walk, a scan) reads the session's `sql_mode` and raises its
  warnings in the statement's area; it read the default modes.

- **`sql_mode` `ONLY_FULL_GROUP_BY` is enforced**, with MySQL's errors and
  texts: 1055 for the select list, `ORDER BY` and a window's `PARTITION BY`
  / `ORDER BY` of a grouped query, 1140 in an aggregated query without
  `GROUP BY`, and 3065 for `SELECT DISTINCT ... ORDER BY` a column the
  select list does not have. A column is allowed when it is grouped, inside
  an aggregate or `ANY_VALUE()`, or functionally dependent on the grouped
  columns as MySQL 8.0 finds it: a `PRIMARY KEY` or `UNIQUE` key whose
  columns are grouped (`SELECT users.*, COUNT(posts.id) ... GROUP BY
  users.id`), `x = y` and `x = <constant>` in `WHERE` and `ON` (an outer
  join's only toward its inner side), `USING` / `NATURAL`, generated
  columns, and through views, derived tables and CTEs (their keys,
  equalities and `GROUP BY`). `WITH ROLLUP` allows only the grouped columns,
  and `IN` / `EXISTS` subqueries are read as MySQL reads them. Measured
  against MySQL 8.4.3 over about 300 queries, Laravel's grouped shapes
  included. The mode was accepted in `sql_mode` but not enforced.
- **Stored procedures and triggers run under the `sql_mode` they were
  created with**, as in MySQL, and the caller's mode comes back when the
  body ends, after an error too. The mode is recorded at `CREATE PROCEDURE`
  / `CREATE TRIGGER` in MySQL's spelling (upper case, MySQL's order:
  `strict_trans_tables,only_full_group_by` is
  `ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES`) and shown in `SHOW CREATE
  PROCEDURE`, `SHOW CREATE TRIGGER`, `SHOW TRIGGERS` and
  `information_schema.ROUTINES` / `TRIGGERS` (`SQL_MODE`); they showed the
  server default. A body ran under the caller's mode, so a procedure
  created for the loose mode failed when called from a default session.
  A `BEFORE` trigger's `SET NEW.col = ...` is strict as the trigger's mode
  is (`'abc'` into an INT is 0 outside strict mode; it was always 1366).
- **`SET sql_mode = ...` in a procedure body** sets the session's mode for
  the rest of the body (also `@@sql_mode`, `@@SESSION.sql_mode`, `SESSION
  sql_mode`), unless a parameter or local variable has that name. It made
  a local variable named `sql_mode`, and a later `@@sql_mode` in the body
  was a syntax error.
- **`@@name` in a procedure's `SET`, `DECLARE ... DEFAULT` or condition**
  reads the session's variable; it read the server default (`SET @m =
  @@sql_mode` gave the default mode whatever the session's was). A
  parameter or local named like a variable (`sql_mode`) no longer replaces
  the name after `@@`.
- **A materialized view refreshes under the `sql_mode` it was created
  with**, on `REFRESH` and when read stale, whoever reads it; one stored
  by 1.13.34 or older, under that version's default. Its query used to run
  under the reading session's mode.
- **`ANY_VALUE()`** is supported; it was 1235 `unknown function`.
- **A grouped query's expression over a column the groups determine** has
  its value: `SELECT id, a + b FROM t GROUP BY id` gave NULL for `a + b`
  (only a bare column, or one that was grouped, was read).
- **`SELECT a, COUNT(*) FROM t`** (without `ONLY_FULL_GROUP_BY`) gives the
  first row's `a`, as MySQL does; it gave NULL when the whole table was
  counted or summed without a `WHERE` (also `SELECT id, SUM(COUNT(*)) OVER
  () FROM t`).
- `GROUP BY one WITH ROLLUP`, where `one` is a select-list alias, is NULL in
  the super-aggregate row (it took a row's value once the grand total kept
  one).
- **An aggregate of the outer query inside a subquery** is computed over the
  outer query's groups, as in MySQL: `SELECT a, (SELECT COUNT(*) FROM u
  WHERE u.x < SUM(t.b)) FROM t GROUP BY a`, `HAVING (SELECT ... WHERE u.k =
  MAX(t.k))`, `ORDER BY (SELECT ...)` and `SELECT (SELECT SUM(t.b)) FROM t`
  (one row, the sum). The aggregate is the outer query's when all its
  columns are the outer query's (`SUM(t.b + u.x)` stays the subquery's), and
  a `COUNT(*)` in the subquery's `WHERE` counts the outer group; it makes a
  query without `GROUP BY` one group. In an implicit group over no rows such
  a subquery in the select list is NULL, as in MySQL. They were refused
  (`aggregate function sum is not allowed in row expression`) or computed
  over the subquery's rows. An aggregate of a query not aggregated
  otherwise, only in its `ORDER BY`, is MySQL's 3029.
- **Correlated subqueries and windows over a grouped query**: a correlated
  subquery in the select list, `HAVING` or `ORDER BY` of a grouped query
  with window functions, a window function in the `ORDER BY` of a grouped
  query (`ORDER BY ROW_NUMBER() OVER (...)`), a subquery inside a window's
  `OVER (...)`, and without grouping a window beside a correlated subquery,
  a window only in `ORDER BY` and a correlated subquery only in `ORDER BY`
  now run as in MySQL; they were 1235 or `unknown function`.
- **`GROUP BY c` / `HAVING c` over a view, CTE or derived table MySQL
  merges**: where the select list's `c` is another plain column of it
  (`SELECT n AS c FROM (SELECT c, n FROM t) d GROUP BY c`), `GROUP BY` and
  `HAVING` take the item, as MySQL does; a derived table MySQL does not
  merge (`LIMIT`, `DISTINCT`), an expression item and a table's own column
  leave the name to the FROM's column. `HAVING c` of a grouped column the
  select list does not have (`SELECT COUNT(*) FROM t GROUP BY c HAVING c >
  'a'`) works; it was 1054.
- **`LIMIT` takes what MySQL's grammar takes**: an unsigned integer literal,
  a `?` of a prepared statement or a routine's variable. `LIMIT @v`, `LIMIT
  @@var`, `LIMIT 1+1`, `LIMIT (2)`, `LIMIT -1`, `LIMIT '2'`, `LIMIT 2.0`,
  `LIMIT NULL`, `LIMIT TRUE`, a hex, bit or float literal and a number past
  18446744073709551615 are 1064 near the operand, with MySQL's text, in
  `SELECT`, `UPDATE`, `DELETE`, `UNION`, subqueries, `SHOW WARNINGS`,
  `PREPARE` (on both protocols) and routine bodies (at `CREATE PROCEDURE`);
  `LIMIT n` outside a routine is 1327 `Undeclared variable: n`. `LIMIT @v`
  used the variable's value; the others were 1105 or ran. The check covers
  the embedded API (`Connection::execute`, the C API) and each statement of
  a multi-statement text. `EXECUTE` checks a `LIMIT ?` value as MySQL does:
  a string, decimal or float is 1210, a negative number 1690, NULL is 0;
  `COM_STMT_EXECUTE` too, with MySQL's rules there: a negative integer is
  1690 and a float 1210, NULL is 0, and a string is read by its leading
  integer (`'2abc'` is 2, `'-1'` every row). A routine's NULL variable is 0
  and a negative one every row, as in MySQL; they were 1105.
- An aggregate where its query takes none (`WHERE SUM(b) > 1`, an outer
  query's aggregate in a subquery of its `WHERE`: `WHERE EXISTS (SELECT 1
  FROM u WHERE u.x < SUM(t.b))`) is MySQL's 1111, `Invalid use of group
  function`; it was 1105, and the subquery form ran.
- `SELECT COUNT(*)`, `SELECT AVG(10)` and other aggregates without `FROM`
  are over one row, with `WHERE` and `HAVING`; they were 1235.

## [1.13.34] - 2026-12-20

MySQL warnings; roles (`SET ROLE`, `CURRENT_ROLE()`); compound interval
units; `--` comments as in MySQL; and wrong results fixed in `GROUP BY 1`,
`SELECT * ... ORDER BY n` and window functions over a grouped query.

### Upgrading

- No change to the database file and no configuration changes.
- Warnings are reported: `SHOW WARNINGS`, `SHOW ERRORS`,
  `@@warning_count` and the warning count in OK and EOF packets. Clients
  now see non-zero counts, and the `mysql` client prints them.
- A date function result out of range (`DATE_ADD('9999-12-31', INTERVAL 1
  DAY)`) is error 1441 in a strict-mode INSERT or UPDATE; it was stored as
  NULL. Outside strict mode it is NULL with warning 1441.
- Outside strict mode, a string too long for its column is cut to fit with
  warning 1265; it was stored whole. In strict mode, TINYTEXT, MEDIUMTEXT
  and BLOB-family values over their limit are 1406, and a value whose cut
  part is only spaces is accepted, as in MySQL. Rows already stored keep
  their values.
- `--` directly followed by text is no longer a comment: `SELECT 1--1` is
  2, and `SELECT 1 --note` is 1054, as in MySQL.
- `GROUP BY 1` groups by the first select-list item, `SELECT * ... ORDER BY
  n` sorts, and window functions in a grouped query run once per group:
  such queries return different, correct rows. `ORDER BY 0`, out-of-range
  positions and window positions are errors, as in MySQL.
- Ambiguous names in ORDER BY, GROUP BY and HAVING are 1052 with MySQL's
  text; they were 1105.
- `SELECT *` from `information_schema.columns` returns MySQL's 22 columns
  in MySQL's order; code that reads it by position must change. New ENUM,
  SET and BLOB-family columns are described with their MySQL types.
- `SET ROLE` and `SET DEFAULT ROLE` now run, and `CURRENT_ROLE()` lists the
  active roles. A WRITE account can create and refresh materialized views
  (a stored account also needs CREATE); a materialized view whose stored
  query is more than one statement no longer refreshes (1064).

### Fixed

- **A window function in a grouped query runs over the groups**, as in
  MySQL. `SELECT c, ROW_NUMBER() OVER (ORDER BY c) FROM t GROUP BY c` gave
  a row for each table row, numbered over them all; it now gives one row a
  group. An aggregate inside a window is the group's, so `SUM(COUNT(*)) OVER
  ()`, `RANK() OVER (ORDER BY SUM(n))` and `PARTITION BY COUNT(*)` work;
  they were refused as nested. Also with `HAVING`, `WITH ROLLUP`, `DISTINCT`,
  joins, named windows, a `*`, an uncorrelated subquery and the query's
  `ORDER BY` / `LIMIT`. `HAVING c`, where `GROUP BY c` takes the table's
  column and the select list's `c` is another item, reads the column, as in
  MySQL. A correlated subquery in such a query, and a window function in the
  `ORDER BY` of a grouped query, are refused (1235) rather than run over the
  table's rows. An aggregate inside an aggregate is now 1111, as in MySQL;
  it was 1105.
- **`GROUP BY 1` groups by the first select-list item**, as in MySQL. A
  position was read as the constant 1, so `SELECT c, COUNT(*) FROM t GROUP
  BY 1` gave one row, and `SELECT n % 2, COUNT(*) ... GROUP BY 1` one row
  with NULL. It is now the item, with `WITH ROLLUP`, `HAVING`, in
  subqueries, views, `UNION` branches, `INSERT ... SELECT` and `CREATE TABLE
  ... SELECT`. A position past the list is 1054 (`Unknown column '3' in
  'group statement'`), one on an aggregate 1056 (`Can't group on
  'COUNT(*)'`). Also: `SELECT * ... ORDER BY 2` sorts by the second column
  of the `*`; it did not sort at all. A position counts a `*` as its
  columns in `GROUP BY` too (`SELECT *, COUNT(*) FROM t GROUP BY 2`).
  `ORDER BY 0` and a position past the list (or past a `*`'s columns) are
  1054; they were accepted, 1105, or left the rows unsorted. A window's
  `PARTITION BY 1` or `ORDER BY 1` is 3592, as in MySQL; it was a constant.
  A value is never a position, as in MySQL: `GROUP BY @v`, `ORDER BY ?` in
  a prepared statement (binary or `PREPARE`, whether it runs from a plan or
  from its text) and a routine's variable there group or sort by the value.
  Such a value is shown as written in the process list, the audit and
  slow-query logs and error messages. A `*` over a table that does not
  exist is 1146 with a position too.
- **Compound interval units work**: `SECOND_MICROSECOND`,
  `MINUTE_MICROSECOND`, `MINUTE_SECOND`, `HOUR_MICROSECOND`, `HOUR_SECOND`,
  `HOUR_MINUTE`, `DAY_MICROSECOND`, `DAY_SECOND`, `DAY_MINUTE`, `DAY_HOUR`
  and `YEAR_MONTH`, in `DATE_ADD`, `DATE_SUB`, `d + INTERVAL ...`, `d -
  INTERVAL ...` and `EXTRACT(unit FROM ...)`. They were syntax errors. The
  value is read as MySQL reads it (`'1:30'`, `'-1 2'`, `1.30`, `'5'` for the
  last field), and too many numbers give NULL. `INTERVAL NULL DAY` is NULL;
  it left the date as it was. A unit MySQL does not have (`CENTURY`,
  `EPOCH`) and `INTERVAL ... HOUR TO MINUTE` are 1064; they were accepted.
- **`--` is a comment only before a space or a control character**, or at
  the end, as in MySQL: `SELECT 1--1` is 2; it was 1, the rest read as a
  comment. Strings, quoted names, statement splitting, `?` counting
  (`?--?` is two placeholders) and procedure bodies follow the same rule. A
  `--` written straight before text (`SELECT 1 --note`) is no longer a
  comment, so such a statement now fails as it does in MySQL.
- **`SELECT 'c', c FROM t ORDER BY c` runs**, as in MySQL: a bare name in
  `ORDER BY`, `GROUP BY` or `HAVING` that two select-list items go by is the
  one MySQL takes (the literal, here), and was refused as ambiguous. Where
  MySQL refuses it -- two different columns by the name, `SELECT a AS c, c
  ... ORDER BY c`, or a `UNION` with two columns by it -- the error is now
  MySQL's 1052, `Column 'c' in order clause is ambiguous` (`group
  statement`, `having clause`), not 1105. `GROUP BY c`, and `c` inside a
  `GROUP BY` or `ORDER BY` expression, read the FROM's columns as MySQL does:
  `SELECT 'c', c + 1 AS c, COUNT(*) FROM t GROUP BY c` groups by `t.c`, in a
  join too when one table has `c`; when two tables have it, `GROUP BY c`
  takes the select list's item and `ORDER BY c + 0` is 1052.
- **Warnings, as MySQL keeps them.** Each session has MySQL's diagnostics
  area: `SHOW WARNINGS [LIMIT ...]`, `SHOW ERRORS`, `SHOW COUNT(*)
  WARNINGS|ERRORS`, `@@warning_count`, `@@error_count`, `@@max_error_count`
  and `@@sql_notes` answer as in MySQL 8.4, and the OK and EOF packets
  (text protocol, multi-statement batches, `CALL`, `COM_STMT_EXECUTE`) and
  the `Warnings:` of the info text carry the count. `SHOW WARNINGS` was
  always empty and every count 0. Every statement but a diagnostic one
  clears the area; a failing one leaves its error there. A diagnostic
  statement is recognised with comments and whitespace anywhere in it
  (`/* app */ SHOW WARNINGS`, as sqlcommenter sends it).
- **Warning 1441 for a date function out of range**: `DATE_ADD('9999-12-31',
  INTERVAL 1 DAY)`, `+ INTERVAL`, `ADDDATE`, `DATE_SUB`, `SUBDATE` and
  `TIMESTAMPADD` are NULL with `Datetime function: datetime field
  overflow`, `ADDTIME` with `add_time field overflow`; in strict mode an
  INSERT or UPDATE fails with error 1441, as in MySQL, where it stored NULL.
  A result in year 0 is `0000-00-00` (it was a date in year 0, or NULL), as
  MySQL counts days.
- **`MAKEDATE` and `FROM_DAYS`** exist, with MySQL's results (`FROM_DAYS`
  of year 10000 is NULL with warning 1441). They were unknown functions.
- **Warning 1265 for a string cut to its column** outside strict mode or
  with `IGNORE`, and note 1265 when only spaces are cut off a `VARCHAR` or
  TEXT (in strict mode too), with the row number; `INSERT IGNORE` and
  `UPDATE IGNORE` raise MySQL's 1062, 1264, 1048, 3819 and 1265 for what
  they skip or change, and `Records: 3  Duplicates: 2  Warnings: 2` counts
  them.
- **Outside strict mode an integer too large for its column is its bound**
  (127 in a TINYINT) with warning 1264, a string with a number in front is
  that number in a DOUBLE or DECIMAL (`'1.5y'` is 1.5) with 1265, and an
  `ENUM` non-member is `''` with 1265, as MySQL stores them. They were
  refused. `'12x'` in an INT, and an unreadable date, warn 1265; `'abc'` in
  an INT 1366.
- **Warning 1292** for a string read as a number in arithmetic (`'2024x' +
  0`), **1365** for division by zero under `ERROR_FOR_DIVISION_BY_ZERO` (an
  error in a strict INSERT or UPDATE), and **notes 1051 and 1050** for
  `DROP TABLE|VIEW IF EXISTS` and `CREATE TABLE IF NOT EXISTS`.
- **Outside strict mode a string too long for its column is cut to it**, as
  MySQL stores it: `'abcdef'` in a `VARCHAR(3)` is `'abc'`. It was stored
  whole. Characters for `CHAR` and `VARCHAR`, bytes for `BINARY`,
  `VARBINARY`, the BLOB family, `TINYTEXT`, `MEDIUMTEXT` and `LONGTEXT` (at
  a character boundary), on INSERT (every row), INSERT ... SELECT, UPDATE, a multi-table
  UPDATE, `ON DUPLICATE KEY UPDATE`, REPLACE, `CREATE TABLE ... SELECT` and
  `ALTER ... MODIFY`, with MySQL's warning 1265.
- **Trailing spaces cut off a character string are not 1406 in strict
  mode**: `'abc  '` in a `VARCHAR(3)` or a `CHAR(3)` is stored as `'abc'`,
  as in MySQL. A binary string's trailing spaces still count.
- **A BLOB, `TINYTEXT`, `MEDIUMTEXT` or `LONGTEXT` value longer than its
  type is 1406 in strict mode** (`TINYTEXT` and `TINYBLOB` hold 255 bytes);
  it was stored whole. `INSERT IGNORE` cuts it. A plain `TEXT` is not
  limited yet: spatial columns are declared as one.
- **`information_schema.columns` has `CHARACTER_OCTET_LENGTH`**, and MySQL's
  22 columns in MySQL's order for `SELECT *`: `TABLE_CATALOG`,
  `DATETIME_PRECISION` and `SRS_ID` were missing, and `CHARACTER_SET_NAME`,
  `COLLATION_NAME` and `PRIVILEGES` were elsewhere. Selecting the rows of
  information_schema's own views dropped the connection.
- **`TINYBLOB`, `MEDIUMBLOB`, `LONGBLOB`, `BLOB(n)`, `ENUM` and `SET`
  columns are described as MySQL describes them** in `SHOW COLUMNS` and
  `information_schema.columns`, with their lengths; they were `blob` without
  one and `text`. `SHOW CREATE TABLE` writes an ENUM's and a SET's
  members as declared (`ENUM('small','Large')`) and not the CHECK their
  membership is stored as, so a dump (`mysqldump` included) restores the
  table as it was. A table created before keeps its `TEXT` and its CHECK,
  as before.
- **An UPDATE or `ON DUPLICATE KEY UPDATE` checks only what it changes**:
  a stored value longer than its column (a `TINYTEXT` from before its limit,
  a `VARCHAR` written outside strict mode by an earlier version), or an
  integer outside its width, is neither cut nor refused with 1406 or 1264
  when the statement writes another column. A strict-mode UPDATE of another
  column was refused with 1406 before too.
- **`ALTER ... MODIFY` that makes two values of a unique index one is
  1062**, as in MySQL, and leaves the table as it was: cutting
  `'abcdef'` and `'abcxyz'` to a `VARCHAR(3)` outside strict mode, or padding
  `'a'` and `X'6100'` to a `BINARY(3)`, wrote both rows under one index
  entry.
- **`SET ROLE`, `SET DEFAULT ROLE` and `CURRENT_ROLE()`.** Every granted
  role is still active at login, as with MySQL's
  `activate_all_roles_on_login=ON`, which `@@activate_all_roles_on_login`
  now reports (it was NULL). `SET ROLE DEFAULT | NONE | ALL | ALL EXCEPT
  ... | r1, r2` was refused as unsupported; it now changes which roles
  count in every privilege check on the session, and `SET ROLE NONE` leaves
  the account its own privileges. `SET DEFAULT ROLE NONE | ALL | r1, r2 TO
  u` was a syntax error; an account may set its own, anyone's with ADMIN
  (1227 without), and it commits the open transaction, as in MySQL. A role
  not granted is 3530, `ALL TO` an unknown account 3523. `CURRENT_ROLE()`
  was always `NONE`; it lists the active roles as MySQL does:
  `` `r1`@`%`,`r2`@`%` ``, in a statement, a view and a column `DEFAULT`
  alike. A procedure or trigger runs as its definer, `root@%`, who has no
  roles, so there `CURRENT_ROLE()` is `NONE` and `SET ROLE` applies to the
  body alone (a role named is 3530), as MySQL treats a definer's roles; it
  never changes the caller's. `SET DEFAULT ROLE` is refused in a read-only
  session or transaction (1792), as `GRANT` is. `REVOKE` of a role also
  takes it out of the account's default roles, and `DROP USER`/`DROP ROLE`
  delete the default roles naming the account.
- **A WRITE account can create and refresh a materialized view.** Both are
  gated at WRITE, but the `DROP TABLE` and `CREATE TABLE ... AS` they run
  inside needed ADMIN, so a WRITE account got past the gate and was refused
  halfway. Those steps now run with the server's own authority, after the
  view's query is checked against the caller's own privileges -- column
  grants and views' definers included -- so a view shows no one what they
  could not read directly. An account made with `CREATE USER` also needs
  `CREATE` to create one. `DROP MATERIALIZED VIEW` is still `DROP TABLE`,
  ADMIN's. The view's query must be one `SELECT` (1064 otherwise), checked
  before it is stored and again at every refresh, which also covers views
  stored by earlier versions; the view's name is quoted in the statements
  run for it, so a backtick in it no longer ends the name.

## [1.13.33] - 2026-12-19

`BINARY(n)` holds n bytes, padded with `0x00`, as in MySQL.

### Upgrading

- No change to the database file and no configuration changes.
- `BINARY(n)` values are padded to n bytes as they are written. Rows
  written before keep their unpadded values, which no longer equal a
  padded value (`X'61'` is not `X'61000000'`); `ALTER TABLE t MODIFY b
  BINARY(n)` pads them, and refuses with 1062 if two primary keys become
  one.
- A `BINARY` or `VARBINARY` value longer than its column is 1406 in strict
  mode, counted in bytes; it was stored whole.
- The text of 1406 no longer starts with `data too long:`.

### Fixed

- **`BINARY(n)` holds n bytes, padded with `0x00`.** A shorter value was
  stored as given: `X'61'` in a `BINARY(4)` was `X'61'`, one byte long, not
  equal to `X'61000000'`, and a second key with it. Values are now padded on
  INSERT, UPDATE, `ON DUPLICATE KEY UPDATE`, a DEFAULT, `CREATE TABLE ... AS
  SELECT` and `ALTER ... MODIFY`/`CHANGE` (which moves a padded primary key's
  rows, and refuses with 1062 two keys padding makes equal), and `ALTER ...
  ADD COLUMN` pads its default. `CAST(x AS BINARY(n))` is n bytes, cut or
  padded; it was x.
- **A `BINARY` or `VARBINARY` value longer than its column is 1406** in strict
  mode, counted in bytes; it was stored whole. `INSERT IGNORE` cuts it.
- The text of 1406 is MySQL's, without a `data too long:` prefix of ours.
- **A binary value in a 1062 is shown as MySQL shows it**: `'\x00a'`, with
  the `BINARY(n)` padding left out. The bytes went out raw, and a client cut
  the message at the first `0x00`.

## [1.13.32] - 2026-12-19

The fixes for the remaining P1 and P2 points of the external audit:
logins, replication and PITR, storage and Raft, SQL semantics and edge
cases, wire details, roles, materialized views and `elyrasql mcp`.

### Upgrading

- No change to the database file. The Raft log (`.raftlog`) gains a
  CRC32 record after each entry; 1.13.31 and earlier skip it, so a node
  can be moved back. A log from before is read as it is and gets
  checksums at its next write.
- Refused logins are 1045 `Access denied for user ... (using password:
  YES|NO)`, as in MySQL; they were 1698. With `caching_sha2_password`, a
  password sent for an account without one is refused.
- A replica or Raft follower no longer accepts writes from an account
  whose grants (or roles) allow them: the node's read-only cap holds.
- Roles granted to an account count in every privilege check, also for
  BACKUP, GRANT, CREATE PROCEDURE/TRIGGER, RENAME TABLE, the reserved
  admin connection and COM_DEBUG.
- `elyrasql mcp`'s `query` tool runs one statement: SELECT and the other
  reads, and INSERT/UPDATE/DELETE/REPLACE with `--allow-writes`. SET,
  USE, transactions, LOCK TABLES, CALL, PREPARE and schema statements are
  refused. Requests are capped at 4 MiB.
- `serve --binlog` refuses to start on a binlog that a stopped `binlog
  replay --until-lsn` came from, or on one with a gap after the
  database's LSN. See docs/backup.md for the PITR steps.
- `restore --force` refuses a data file in use by a running server.
- Integer columns are range-checked in every `sql_mode` in `CREATE TABLE
  ... AS SELECT` (1264), in defaults (1067) and in `ALTER`.
- `elyrasql cluster` takes `--user`, `--password` and `--auth`, and
  AppendEntries is capped by `ELYRASQL_RAFT_APPEND_MAX_BYTES` (1 MiB).

### Fixed

- **A role's privileges count everywhere.** Statements the engine handles as
  text -- `CREATE PROCEDURE`/`TRIGGER`, `RENAME TABLE`, `GRANT`, `BACKUP`,
  `LOCK TABLES`, table options, `DROP INDEX`, partitions, `LOAD DATA` and the
  rest -- and the server's own checks for the administrator-reserved
  connection slot, `COM_DEBUG` and the full process list read the account's
  own tier alone, so a user who was an administrator through `GRANT role TO
  user` could `CREATE TABLE` but not `CREATE PROCEDURE`. Roles are read fresh
  on each check, so one revoked applies to the next statement.
- **A replica or cluster follower accepts no writes from a stored account.**
  The server caps every connection there at read, but the engine raised it
  again by the account's grants: an account granted `INSERT` (its own, or a
  role's) wrote to a replica rows its primary never had.
- **A stale materialized view can be read by anyone allowed to read it.**
  The auto-refresh ran with the reader's privilege, and its `DROP TABLE`
  needs ADMIN: every `SELECT` on a stale view by anyone else -- a reader, a
  writer, `elyrasql mcp`, any connection on a replica or follower -- failed.
  It now runs with the server's own authority after the reader's right to
  the view is checked; a replica, a follower and a read-only transaction read
  the view as last refreshed.
- **`elyrasql mcp`: one statement per call, and nothing that outlives it.**
  `SELECT 1; DELETE FROM t` ran both statements and answered with the first
  one's result; it is refused now and none of it runs. `query` runs only reads
  and row changes: `SET`, `USE`, transactions, locks, `CALL` and every schema
  statement are refused, so an agent can no longer turn off foreign key checks
  for the session or, with `--allow-writes`, drop a partition. A request line
  over 4 MiB is answered with a JSON-RPC error instead of being read into
  memory without bound.
- **The handshake carries the connection's id.** Every client was told it
  was connection 8 (`mysql_thread_id()`), whatever `CONNECTION_ID()` said, so
  a client that killed its own query by that id killed another connection's,
  or none.
- **`SHOW PROCESSLIST` and `SHOW STATUS` among several statements** answer as
  they do alone. They listed only the engine's own session, as process 1, and
  its counters.
- **HAVING after `*` tests its own expression.** `SELECT *, COUNT(*) ... GROUP
  BY a, b HAVING COUNT(*) > 1` paired the SELECT list with the output columns
  one to one, so `COUNT(*)` was read from a column of the table. HAVING also
  read expressions by output name, which two joined columns can share.
- **A `utf8mb4_bin` column keeps case** in `UNION`, `INTERSECT`, `EXCEPT`, a
  recursive CTE, `OVER (PARTITION BY ...)`, `OVER (ORDER BY ...)`, the ORDER
  BY of a query with window functions, and `GROUP_CONCAT(... ORDER BY ...)`:
  `'a'` and `'A'` were one row or partition, or sorted as equal. A `UNION`
  with a `_bin` branch is `_bin`, as in MySQL.
- `ORDER BY 2` in a query with window functions orders by the second column;
  it did not order at all.
- **Session functions are read everywhere in a statement.** `NOW()`,
  `LAST_INSERT_ID()`, `DATABASE()` and the rest were resolved only in the
  outer SELECT list, WHERE and ORDER BY, and in INSERT ... SELECT and UPDATE.
  In a DELETE, a CTE, a derived table, a later UNION branch, a JOIN's ON,
  HAVING or `ON DUPLICATE KEY UPDATE`, `NOW()` ignored `time_zone`,
  `LAST_INSERT_ID()` was 0 and `DATABASE()` the default database.
- **`INSERT ... AS new` follows MySQL's rules for bare names.** A column the
  row does not have (`b = b + new.a`) was 1052; it is the table's. A column
  alias that is also a table column (`AS new(x, b) ... a = b`) is 1052; it
  was taken as the row's.
- **Binary values stay whole in `new.col` and `VALUES(col)`**, and in a
  correlated subquery's result; they went through a lossy UTF-8 conversion
  (`FF` became `EF BF BD`). A VECTOR in a trigger's `NEW`/`OLD` is its value;
  it was NULL.
- **BIGINT UNSIGNED keeps all 64 bits** in `CAST('18446744073709551615' AS
  UNSIGNED)` and `BIT_OR` / `BIT_AND` / `BIT_XOR`: every value from 2^63 up
  became 9223372036854775807.
- `JSON_QUOTE()` is a string, as in MySQL; it was described as JSON.
- **`caching_sha2_password`: a password for an account without one is
  refused.** With `ELYRASQL_AUTH_PLUGIN=caching_sha2_password`, any password
  opened an account created with an empty password. It is now refused with
  1045, as in MySQL. A server without accounts still takes any password.
- **A client that answers with another plugin is asked to switch.** The
  server sent an Auth Switch Request only when the client's answer was empty,
  so a client whose plugin differs from the account's -- most often in a
  `COM_CHANGE_USER` -- had its answer checked as the wrong plugin's and was
  refused. It is now asked whenever the plugins differ, as in MySQL.
- A refused login is 1045 (`Access denied for user 'u' (using password:
  YES)`), as in MySQL; it was 1698 with a text of ElyraSQL's own.
- **An integer column holds only its range.** `CREATE TABLE t (c TINYINT)
  AS SELECT 1000`, a `DEFAULT 1000` on a TINYINT, and `MODIFY` to a narrower
  type outside strict mode each stored a value the column cannot hold, and a
  prepared statement reading it lost its connection. They are now 1264, 1067
  and 1264, as in MySQL (which clamps outside strict mode, where ElyraSQL
  refuses, as it does on INSERT). A table made by `CREATE TABLE ... AS SELECT`
  with declared columns now keeps their widths for later writes too.
- **A YEAR in a `UNION` with another type is not a YEAR.** `SELECT y ... UNION
  ALL SELECT 100000` was sent as a YEAR, and a prepared statement lost its
  connection.
- **A value a column cannot be sent as is an error, not a dropped
  connection.** Over the binary protocol the row is dropped and an error
  sent in its place.
- `SET sql_mode = DEFAULT` sets the default mode; it set a mode named
  `DEFAULT`, which turned strict mode off. The same for `autocommit` and
  `foreign_key_checks`.
- **Cluster: the commit quorum is over the members.** It was over the
  followers that had answered, so right after `AddPeer` a majority of the
  old members committed (two of five), and a removed member kept counting.
  A member that has not answered now counts as holding nothing, and
  `RemovePeer` forgets its progress.
- **Cluster: a write is never answered with another write's result.** A
  leader deposed between its check and its append could leave a client
  waiting on an index that a later leadership filled with another entry, and
  answer it `OK`. A proposal now looks at the leadership again after it
  waits, a new leadership fails the waiters of an earlier one, and an entry
  of an earlier term is never appended after one of a later term.
- **Cluster: no entry is applied while a snapshot is installed**, so one
  applied late can no longer put older data and an older applied index over
  the snapshot.
- **Cluster: crash safety with `ELYRASQL_SYNC=normal`.** The log was
  compacted, and a snapshot recorded as installed, before the database had
  the data on disk; a power loss could leave a node behind its log's start,
  with entries gone from both. The database is flushed first now, and a node
  that starts behind its log's start starts over as a new member and is sent
  the leader's database.
- **Cluster: a snapshot part with keys out of order is refused.** It made an
  inverted range, on which the storage panicked and the server aborted. An
  inverted range is now empty everywhere in the storage.
- **C API: `elyra_last_error()` stays valid until the next failing call**, as
  documented. Every call freed it, also a successful one, so a host that
  read the message, ran a cleanup call and then logged it read freed memory.
- **C API: a failing call sets its out-pointer to `NULL`.** It left it
  untouched, so a cleanup path freeing an uninitialised handle freed a wild
  pointer.
- **C API: binary values come back whole.** A value holding a NUL byte (any
  `BINARY(n)`, most binary strings) was an error, and a binary string's
  non-UTF-8 bytes were replaced. A value's bytes are now returned as stored,
  with the new `elyra_rows_value_len` for their length.
- **Embedded: a `Connection` may outlive its `Database`.** Dropping the
  `Database` first waited 5 seconds and then deleted a temporary database's
  file under the live connection. The file now closes, and a temporary one is
  deleted, when the last handle is dropped.
- **A recursive CTE's `LIMIT` / `OFFSET` applies to the CTE.** It was copied
  into the anchor and into every iteration: `LIMIT 5 OFFSET 1` returned no
  rows, and `LIMIT 4` without a `WHERE` ran until the iteration limit. Now it
  applies once to all rows and ends the recursion when it is reached, as in
  MySQL. An `ORDER BY` there is 1235, as in MySQL; it was 1054.
- **A recursive CTE can no longer take the server's memory.** Its rows are
  held in memory, and a recursive term that multiplies them (a cross join
  with two rows doubles them each iteration) ran the server out of memory
  well within the iteration limit. It is now refused past
  `ELYRASQL_CTE_MAX_BYTES` (default 1 GiB).
- The iteration limit is `@@cte_max_recursion_depth`, settable per session
  as in MySQL (default 1000), and exceeding it is 3636 with MySQL's text; it
  was a fixed 1000 and 1105.
- **`CREATE TEMPORARY TABLE` makes a temporary table.** It made an
  ordinary table: every connection saw it, it stayed after the connection
  ended, and `CREATE TEMPORARY TABLE t` failed with 1050 when a table `t`
  existed -- after which `DROP TABLE t` dropped the real table. Now it is the
  connection's own, as in MySQL: other connections do not see it and can
  have their own of the same name, it hides a table of the same name, `DROP
  TABLE` drops it first, and it is dropped when the connection ends or is
  reset. Listings do not show it, and `SHOW CREATE TABLE` shows `CREATE
  TEMPORARY TABLE`. A start drops any a crash left behind. A view over one
  is 1352, a trigger on one 1361, and a foreign key on or to one 1215/1824,
  as in MySQL.
- `DROP TABLE` of a missing table is 1051 (`Unknown table 'db.t'`), as in
  MySQL; it was 1146.
- A negated integer literal beyond BIGINT (`-9223372036854775809`,
  `-(18446744073709551615)`) is a DECIMAL, as in MySQL; it was 1690. So
  `SELECT * ... WHERE a > -9223372036854775809` answers as `SELECT COUNT(*)`
  with the same `WHERE` already did. Negating such a column value is still
  1690.
- **A row in `IN` and `NOT IN` is three-valued.** `(1, 9) NOT IN ((1, NULL))`
  is NULL, as in MySQL; it was 1, so `WHERE (a, b) NOT IN (...)` kept rows
  MySQL drops. `(a, b) IN (SELECT x, y ...)` compares whole rows; it compared
  only the first column and never matched. A row of another width is 1241.
- A UNION's `ORDER BY` takes an expression of its columns (`ORDER BY -a`);
  it was refused as an unknown column.
- **An interval or count at the ends of BIGINT no longer panics.**
  `DATE_ADD`/`DATE_SUB`, `+`/`- INTERVAL`, `ADDDATE` and `TIMESTAMPADD` with
  an interval such as `9223372036854775807 SECOND` overflowed, and
  `SUBSTRING_INDEX(s, d, -9223372036854775808)` too; the panic dropped the
  connection, or with the release build's `panic = "abort"` the server. A
  result outside years 0000-9999 is NULL, as in MySQL; it was a date such as
  `10000-01-01` (MySQL also warns 1441, ElyraSQL does not yet).
- **JSON paths and numbers follow the grammar.** An unclosed path (`'$."abc'`,
  `'$[0'`) is 3143; it was read as if closed. A number JSON does not have
  (`+1`, `.5`, `1.`, `01`, or `1e500`, beyond a double) is invalid JSON
  (3141, `JSON_VALID` 0), as in MySQL; it was accepted.
- **A stored procedure's body splits outside quotes and comments.** A `;` or
  a keyword in a `\'`-escaped string, a `"..."` string, a `` `...` `` name or a
  `--`, `#` or `/* */` comment split the statement or started a block, so the
  procedure failed with a syntax error. Comments are now dropped and the
  others kept whole, as MySQL reads them.
- A read of up to 64 keys at once no longer holds up the other tasks of its
  thread. While other reads were in progress it read straight on the async
  worker, so from a cold disk a task queued behind it -- in a cluster, the
  Raft heartbeat -- waited for every key. It now hands the worker on first,
  as a lone read does; a read of one key is unchanged.
- Closing a database waits for a periodic flush under way, and flushes. The
  flush thread could still hold the file when the close reported it
  released, so an immediate reopen failed as locked; and with
  `ELYRASQL_SYNC=normal` or a binlog the last commits were on disk only if
  the periodic flush had run after them. (`elyrasql` itself already flushed
  on SIGINT/SIGTERM.)
- A transaction refused in a group commit (a conflict, a duplicate key) no
  longer counts as resetting the `AUTO_INCREMENT` or row-id counters it
  deleted. It deleted nothing, but the table's id allocator was reloaded
  from the stored counter, behind ids already handed out to inserts not yet
  committed, which could then be handed out again.
- A Raft follower that is behind is sent its entries about 1 MiB per
  `AppendEntries` (`ELYRASQL_RAFT_APPEND_MAX_BYTES`, and at most 8192
  entries), round after round without waiting for a heartbeat. It was sent
  everything it lacked in one message -- up to 128 MiB after a restart --
  which could not arrive within the 500 ms deadline, so it was sent again
  each round and the follower did not catch up until the leader had
  compacted past it and sent it the whole database.
- Each record of a node's Raft log file is followed by a CRC32 of it. A
  record damaged on disk, its framing intact, was read and applied; now the
  log ends there, as at a write a crash cut short. The checksums are
  records an earlier release skips, so a node can still be moved back; a log
  from an earlier release opens as before and gets them at its next write.
- In a cluster, a transaction that wrote nothing -- `SERIALIZABLE`, or with
  rows locked by `FOR SHARE`/`FOR UPDATE` -- commits on a follower. Its
  reads were checked through the Raft log, which a follower may not write
  to, so its `COMMIT` failed ("not the leader"); they are checked on the
  node, against what it has applied, and a leader no longer writes a log
  entry for it.
- `elyrasql cluster` takes `--user`/`--password` and `--auth
  USER:PASS:ROLE`, as `serve` and `replica` do. It took none, so a node
  accepted any login as `Admin` until an account was made with `CREATE
  USER`, and one listening off loopback refused to start, naming options it
  did not have.
- **A replica's acknowledgements of a catch-up from the binlog count.** The
  primary did not note what it streamed to a reconnecting replica from its
  binlog as sent, and dropped the replica's acknowledgements of it as
  impossible. A commit waiting on them under `--sync-replicas` waited until a
  later write was acknowledged -- with `--sync-strict` and no timeout, for
  good if none came. They release it now.
- **A point-in-time recovery stays at the point it stopped at.**
  `binlog-replay` applied every record from the start of the binlog onto a
  backup that already held them, and did not record how far it got. A server
  started on the result with the same `--binlog` found the backup's LSN and
  applied the rest of the binlog, the statement the recovery stopped short of
  included. Replay now starts after the last record the database holds and
  records where it stopped; a server started on the old binlog after a replay
  that stopped short of its end refuses to start, and starts on an empty
  binlog directory.
- **A binlog with records missing after the database's is refused.** A server
  started on a binlog whose segments were purged past the database (an older
  backup), and `binlog-replay` onto it, applied the later records over the
  gap. Both stop with an error now.
- **`PURGE BINARY LOGS` never deletes the segment being written.** A name
  past the newest segment deleted it too, and every later commit went into
  the deleted file: lost to replicas catching up, to point-in-time recovery,
  and to the next start.
- **A replica that bootstrapped at LSN 0 resumes on reconnect.** A replica
  bootstraps at LSN 0 from a primary whose binlog has no record yet. On
  reconnect the primary took it for a new replica and sent it a full
  snapshot, which it cannot apply over its data: it exited with 75 to
  bootstrap again. It now catches up like any other, from the primary's
  binlog. Replicas of this version still work with primaries of earlier ones.
- **A replica stopped in the middle of its first copy starts it again.** A
  primary that was once a replica sent the LSN it had applied as a replica
  with its data, and a replica killed during the copy found it on its next
  start and resumed its half-copied data from there. Only the end of the copy
  records the LSN now.
- **`elyrasql restore` neither writes to the backup nor overwrites a running
  server's file.** It checked the backup by opening it in place, which writes
  to it, so a read-only backup could not be restored, and with `--force` it
  copied the backup over the target in place, truncating the file of a
  server running on it. It now copies the backup next to the target, checks
  the copy, and renames it into place, and refuses a target a server has
  open.

## [1.13.31] - 2026-12-19

`UNIQUE` on a column in `ALTER TABLE` builds its index, keys without a
name are named as in MySQL, and a second primary key is 1068.

### Upgrading

- No change to the database file and no configuration changes.
- `ALTER TABLE ... ADD COLUMN u INT UNIQUE` (and `MODIFY`/`CHANGE` with
  `UNIQUE`) now builds the unique index. When existing rows repeat a
  value the ALTER fails with 1062 and is undone, as in MySQL.
- Keys declared without a name in new statements are named after their
  first column (`a`, `a_2`, ...) instead of `uniq_a`. Existing tables
  keep their index names; a script that drops `uniq_<col>` on a table
  created by 1.13.31 must use the new name.
- A second primary key in `CREATE TABLE` or `ALTER TABLE` is refused
  with 1068.

### Fixed

- **`UNIQUE` on a column in `ALTER TABLE` builds the unique index.**
  `ADD COLUMN u INT UNIQUE`, `MODIFY c INT UNIQUE` and `CHANGE c d INT
  UNIQUE` dropped the UNIQUE without a word, and the column took
  duplicates. The index is built over the existing rows, which must not
  repeat a value (1062, and the ALTER is undone), as in MySQL.
- **Two keys no longer share a name.** `CREATE TABLE t (a INT UNIQUE, ...,
  UNIQUE (a))` named both keys `uniq_a`, and they wrote their entries over
  each other. Keys declared without a name are now named as MySQL names
  them -- after their first column, `a_2`, `a_3`, ... when that is taken --
  in `CREATE TABLE` and `ALTER TABLE ... ADD`, and a name given twice is
  1061. Existing tables keep their names.
- **A second primary key is 1068**, as in MySQL. In `CREATE TABLE` two
  inline `PRIMARY KEY`s made a composite key, and a table-level one
  replaced an inline one; in `ALTER TABLE` it was 1105.
- `UNIQUE KEY` on a column (`b INT UNIQUE KEY`) is accepted; it was 1064.

## [1.13.30] - 2026-12-19

Joins between columns of different types return their rows, TEXT against
JSON compares as JSON everywhere, and a key on a JSON column is refused.

### Upgrading

- No change to the database file and no configuration changes.
- A join between columns of different types now returns the rows MySQL
  does; it returned none.
- `DATE'2020-01-02' = TIMESTAMP'2020-01-02 10:00:00'` is now 0, as in
  MySQL (a DATE is midnight).
- `INDEX`, `UNIQUE` or `PRIMARY KEY` on a JSON column is refused with
  3152. An index on JSON an older release built is no longer used for
  lookups or ordering; drop it with `DROP INDEX`.

### Fixed

- **Joins between columns of different types return their rows.** The
  streamed join hashed `int_col = varchar_col`, `decimal_col = double_col`,
  `date_col = datetime_col` and `text_col = json_col` on keys of different
  types that never met, and returned no rows. They are now compared per
  pair with SQL's coercions, as MySQL does: `'2x' = 2` holds, a DATE is
  midnight against a DATETIME.
- **TEXT against JSON compares as JSON in joins and correlated
  subqueries.** The string is a JSON string, compared exactly: `'x'` meets
  `"x"` but not `"X"`, and `'1'` is not the number `1`. The per-pair join
  check, the WHERE filter over a join and a correlated `EXISTS` compared the
  document's text instead.
- **A DATE against a DATETIME compares as datetimes.**
  `DATE'2020-01-02' = TIMESTAMP'2020-01-02 10:00:00'` was 1; it is 0, as in
  MySQL.
- **A key on a JSON column is refused with 3152**, as in MySQL, in `CREATE
  TABLE`, `CREATE INDEX`, `ALTER TABLE ... ADD INDEX/UNIQUE/PRIMARY KEY`,
  `ADD COLUMN ... JSON UNIQUE` and `MODIFY`/`CHANGE` to JSON. An index on
  JSON that an older release built is no longer read: it keyed documents by
  their text, so `WHERE j = CAST('1.0' AS JSON)` missed `1`, and `ORDER BY j
  LIMIT n` came back in text order.

## [1.13.29] - 2026-12-18

`INSERT ... ON DUPLICATE KEY UPDATE` updates the row it collides with as an
UPDATE does, and `LAST_INSERT_ID(expr)` works.

### Upgrading

- No change to the database file and no configuration changes.
- An upsert whose update breaks a unique key, NOT NULL, a CHECK or a
  foreign key is now refused with MySQL's error (1062, 1048, 3819, 1451),
  where it was written. Assigning a generated column is 3105.
- An upsert fires BEFORE and AFTER UPDATE triggers for the rows it updates,
  where it fired AFTER INSERT.

### Fixed

- **`INSERT ... ON DUPLICATE KEY UPDATE` now updates a row as an UPDATE
  does.** An update that changed the primary key wrote the row back under
  its old key, so `WHERE id = <new id>` did not find it. The updated row's
  unique keys were not checked, so it could take a value another row held.
  Its generated columns were not recomputed, its NOT NULL and CHECK
  constraints were not checked, and foreign keys referencing a key it
  changed got no ON UPDATE action. It fired AFTER INSERT where MySQL fires
  BEFORE and AFTER UPDATE. Each row now runs in order against the rows as
  the statement left them, as in MySQL: a key one row gives up is free for
  the next. The update can fail with 1062, 1048, 3819 or 1451, and assigning
  a generated column is 3105.
- **An upsert row that collided with two rows** (on the primary key and on
  a unique key) was an error of Elyra's own, "upsert conflicts with more
  than one unique row". As in MySQL, the row with that primary key is
  updated.
- **`LAST_INSERT_ID(expr)` returned 0.** It returns `expr`. In an
  `ON DUPLICATE KEY UPDATE` it also sets `LAST_INSERT_ID()` and the OK's
  insert id, so the common `id = LAST_INSERT_ID(id)` reports the updated
  row's id. Before, it set the id to 0.
- **An upsert row that updated another row still set `LAST_INSERT_ID()`** to
  the id it was given. As in MySQL, only a row that is inserted sets it.

## [1.13.28] - 2026-12-18

A security release. Prepared statements read their parameters as MySQL
does, and several statements in one text no longer slip past the
multi-statements check.

### Upgrading

- No change to the database file and no configuration changes.
- `USE db; ...`, and a text whose version comment holds a `;`, are 1064
  without `CLIENT_MULTI_STATEMENTS`, as in MySQL, where they ran (in part).
- SQL-level `PREPARE` of several statements is 1064, where it was accepted.
- A `?` inside a version comment that runs is a parameter now; a statement
  with one there takes one more value.

### Security

- **A value bound to a prepared statement could run as SQL.** The scan
  that finds `?` markers read the `/` of `/*/` as closing the comment it
  opens. In `SELECT ... /*/ ? */` it counted a marker the parser does not
  see; with no parsed parameter to put the value in, the statement ran with
  the value pasted into its text -- inside the comment, where a `*/` in the
  value ended the comment and the rest of the value ran as SQL. A comment is
  now read as the parser reads it, and such a statement has no parameters,
  as in MySQL. It took a statement text with `/*/` in it; ordinary
  statements were not affected.
- **Several statements could run without `CLIENT_MULTI_STATEMENTS`.** A `;`
  inside a version comment that runs (`SELECT 1 /*! ; DROP TABLE t */`) was
  not seen as ending a statement, so the check passed, and the engine, which
  runs the comment's body, ran both. And `USE db; ...` was answered by the
  wire layer, which set the database to the whole text and dropped what
  followed without an error. Both are now MySQL's 1064 near the second
  statement, and nothing runs.

### Fixed

- **SQL-level `PREPARE` of several statements was accepted.** It is MySQL's
  1064 near the second statement.
- **A `?` inside a version comment that runs** (`/*! ... */`) was not a
  parameter. It is, as in MySQL.
- **A prepared statement executed again with the types it was first sent
  read wrong values.** `COM_STMT_EXECUTE`'s new-params-bound flag was
  consumed only when it was 1. A client that sends 0 on a later execution,
  reusing the types it sent before -- libmysqlclient, PHP's mysqlnd and
  Connector/J do -- had the 0 read as the first byte of its first value: an
  integer 1 became 256, the string `'abc'` became `''`, and every value after
  it shifted, without an error. The flag is always consumed now, as MySQL
  reads it. A first execution that reuses types it never sent is MySQL's
  1210 `Incorrect arguments to mysqld_stmt_execute`, and a malformed
  parameter block its 1835 `Malformed communication packet.`

## [1.13.27] - 2026-12-18

Several statements in one query only for a client that asked for them, as in
MySQL.

### Upgrading

- No change to the database file and no configuration changes.
- A query of several statements from a client that did not set
  `CLIENT_MULTI_STATEMENTS` nor turn multi-statements on with
  `COM_SET_OPTION` is 1064 near the second statement, and none of it runs,
  where all of it ran. This is what MySQL 8.4 does. A client that asks --
  `mysql_async`, PDO, the `mysql` client, mysqli's `multi_query()` -- is
  unaffected; the server now offers the flag, so one that masks its flags
  with the server's can ask for it.
- `COM_STMT_PREPARE` of several statements is that 1064, where it was
  prepared.

### Fixed

- **Several statements in one query ran for a client that had not asked for
  them.** A client that set `CLIENT_MULTI_RESULTS` had them all run, and one
  with neither that nor `CLIENT_MULTI_STATEMENTS` had them all run and saw
  only the first one's result. As in MySQL 8.4, they now run only for a
  client that set `CLIENT_MULTI_STATEMENTS` or turned them on with
  `COM_SET_OPTION`; for any other the query is 1064 near the second
  statement, and none of it runs. A trailing `;`, empty statement or comment
  is not a second statement.
- **The server did not offer `CLIENT_MULTI_STATEMENTS`** in its greeting, so
  a client that masks its flags with the server's -- `mysql_async` does --
  could not ask for it. It is offered, as MySQL offers it.
- **`COM_STMT_PREPARE` of several statements was prepared.** It is MySQL's
  1064 near the second statement, whatever the client asked for.
- **The 1064 for a second statement** read the text as sent. As in MySQL, it
  is read without its leading white space and the `;` and white space at its
  end: `SELECT 1;\nSELECT 2;\n` is near `'SELECT 2'`, not `'SELECT 2;'`.

## [1.13.26] - 2026-12-17

Unknown commands as MySQL's 1047, and the statement, statistics and debug
commands answered as MySQL answers them.

### Upgrading

- No change to the database file and no configuration changes.
- A command MySQL 8.4 does not know or has removed is 1047 `Unknown command`
  where it got an OK packet. A client that sent one and took the OK for
  success now sees the error.
- `COM_STMT_EXECUTE` of an unknown statement id is 1243, and a statement
  command too short for its fields 1835, where the connection was closed.

### Fixed

- **Unknown commands got an OK packet**, as though carried out -- also
  `COM_SHUTDOWN`, `COM_PROCESS_KILL` and the replication commands. They are
  MySQL's 1047 `Unknown command` now, the connection kept.
- **A statement command for an unknown id dropped the connection.**
  `COM_STMT_EXECUTE` of an id never prepared, or closed, is MySQL's 1243;
  `COM_STMT_SEND_LONG_DATA` for one is dropped without a reply, as MySQL
  drops it; and a statement command too short for its fields is 1835, where
  it closed the connection too.
- **`COM_STMT_RESET`, `COM_STMT_FETCH`, `COM_STATISTICS` and `COM_DEBUG`**
  got the same bare OK. `COM_STMT_RESET` now drops the statement's
  `COM_STMT_SEND_LONG_DATA` data (1243 for an unknown id), `COM_STMT_FETCH`
  is 1421 (no statement runs with a cursor), `COM_STATISTICS` answers
  MySQL's status line, the one `mysqladmin status` prints, and
  `COM_DEBUG` an EOF packet, 1227 for a user who is not an administrator.

## [1.13.25] - 2026-12-17

`COM_SET_OPTION` as MySQL answers it, and the multi-statements option it sets.

### Upgrading

- No change to the database file and no configuration changes.
- `COM_SET_OPTION` is answered with an EOF packet (for `CLIENT_DEPRECATE_EOF`,
  the OK packet headed `0xFE`) where it was an OK packet.
- A client that turns multi-statements off with `COM_SET_OPTION` gets 1064
  for a query of several statements, and none of it runs; it used to run.
  Clients that never send it are unchanged, apart from
  `CLIENT_MULTI_STATEMENTS` on its own now running several statements.

### Fixed

- **`COM_SET_OPTION` was answered with an OK packet, and did nothing.**
  MySQL answers it with an EOF packet -- for a client with
  `CLIENT_DEPRECATE_EOF`, the OK packet headed `0xFE` that stands for one --
  and turns multi-statements on or off. PHP's mysqlnd sends it around
  `multi_query()`. The reply is now MySQL's byte for byte, with the
  session's status flags; with multi-statements off, a query of several
  statements is MySQL's 1064 near the second one, and none of it runs. An
  option other than on (0) and off (1) is 1047, a payload under two bytes
  1835, as in MySQL.
- **`CLIENT_MULTI_STATEMENTS` on its own** did not let a query of several
  statements run: only `CLIENT_MULTI_RESULTS` did, and the text went to the
  engine whole. Either flag now runs them one by one, each with its result.

## [1.13.24] - 2026-12-16

The status flags of `COM_PING` and every other OK packet, as MySQL sends them.

### Upgrading

- No change to the database file and no configuration changes.
- The OK packet for `COM_PING` inside a transaction has
  `SERVER_STATUS_IN_TRANS`. A client that pings to check its transaction
  after an error (Laravel for Rust 0.4) now keeps it and its connection.
- Every OK and EOF packet has `SERVER_STATUS_AUTOCOMMIT` while autocommit is
  on, and `SERVER_STATUS_IN_TRANS_READONLY` in a read-only transaction. A
  client that reads autocommit from the status flags (PyMySQL's
  `get_autocommit()`) now sees it on, as against MySQL.

### Fixed

- **`COM_PING` reported no open transaction.** The OK packet for `COM_PING`
  had no status flags, so inside a transaction `SERVER_STATUS_IN_TRANS` was
  cleared, also after a failed statement left the transaction open. A client
  that pings to learn whether its transaction survived an error -- Laravel
  for Rust 0.4 does -- took it for gone: it sent no `ROLLBACK TO SAVEPOINT`,
  dropped the connection, and lost the outer transaction with the inner one.
  `COM_PING`, `COM_INIT_DB`, `COM_RESET_CONNECTION`, `COM_FIELD_LIST` and the
  OK packet after authentication now carry the session's flags, as MySQL's
  do.
- **`SERVER_STATUS_AUTOCOMMIT` and `SERVER_STATUS_IN_TRANS_READONLY`.** No OK
  or EOF packet carried either flag, so a client reading autocommit from the
  status (PyMySQL's `get_autocommit()`) saw it off. Every OK and EOF packet
  now has `SERVER_STATUS_AUTOCOMMIT` while autocommit is on and
  `SERVER_STATUS_IN_TRANS_READONLY` in a read-only transaction, and the
  handshake greeting `SERVER_STATUS_AUTOCOMMIT`, as in MySQL.

## [1.13.23] - 2026-12-12

SMALLINT, MEDIUMINT and INT columns sent as SHORT, INT24 and LONG.

### Upgrading

- No change to the database file and no configuration changes.
- A `SMALLINT`, `MEDIUMINT` or `INT` column -- an `id` from Laravel's
  `increments()`, an `integer()` -- is described as `SHORT`, `INT24` or
  `LONG` with MySQL's length (6, 9, 11; one less unsigned), and sent two,
  four or four bytes wide over the binary protocol, not as an eight-byte
  `LONGLONG`. Drivers that decode an integer (mysql_async, mysqlnd/PDO,
  mysql2, Connector/J, Go's driver) see no difference. A client that matched
  on the LONGLONG type code, or read a fixed eight bytes from a binary row,
  should follow the column's type, as against MySQL.
- A `UNION` of a TINYINT and an INT is described as the INT (`LONG`), not
  `LONGLONG`.

### Fixed

- **SMALLINT, MEDIUMINT and INT columns are sent as SHORT, INT24 and LONG.**
  Each went out as a `LONGLONG`, eight bytes wide, because every integer is
  stored as a 64-bit integer. MySQL describes them as `SHORT`, `INT24` and
  `LONG` and sends them two, four and four bytes wide, with lengths 6, 9 and
  11 (one less unsigned); so does ElyraSQL now, as it does a TINYINT since
  1.13.22. `MIN`/`MAX` of one keeps its type, and a `UNION` of two is the
  wider of them. A BIGINT stays a `LONGLONG`.

## [1.13.22] - 2026-12-12

TINYINT columns sent as TINY, and integer arithmetic in a grouped query as
BIGINT.

### Upgrading

- No change to the database file and no configuration changes.
- A `TINYINT` column, `TINYINT(1)` included, is described as `TINY` and sent
  one byte wide over the binary protocol, not as `LONGLONG`. Drivers that
  decode an integer see no difference; a client that matched on the
  LONGLONG type code, or read a fixed 8-byte value, should accept TINY, as
  against MySQL.
- `n + 0`, `n * 2` or `n - 1` in a query with `GROUP BY` is described as a
  BIGINT, not a DECIMAL. A client that decoded it as a decimal string should
  decode the integer.

### Fixed

- **TINYINT columns are sent as TINY.** A `TINYINT(1)` -- Laravel's
  boolean column -- a `TINYINT` and a `TINYINT UNSIGNED` went out as
  `LONGLONG`; MySQL describes each as a `TINY` and sends it one byte wide
  over the binary protocol, and so does ElyraSQL now, with MySQL's lengths
  (1, 4, 3) and the UNSIGNED flag. `MIN`/`MAX` of one, and the column through
  a derived table, a view, a join or a `UNION` of TINYINTs, stays a TINY.
- **Integer arithmetic in a grouped query is a BIGINT.** `n + 0`, `n * 2`
  or `n - 1` in a query with `GROUP BY` went out as a DECIMAL; it is a
  BIGINT, as in MySQL. `n / 2` stays a DECIMAL.

## [1.13.21] - 2026-12-12

Comparisons sent as BIGINTs, and `UNION` columns typed from every branch.

### Upgrading

- No change to the database file and no configuration changes.
- A comparison or other predicate (`n = 5`, `NOT b`, `TRUE`, `x IS NULL`,
  `EXISTS`, ...) is described as a BIGINT (`LONGLONG`), not a TINYINT; a
  BOOL column itself is still a TINYINT. Drivers that decode either as an
  integer see no difference; a client that matched on the TINY type code
  should accept LONGLONG, as against MySQL.
- A `UNION`, `INTERSECT` or `EXCEPT` whose branches have different types
  now returns MySQL's type and the values converted to it: a number mixed
  with text is text, an integer with a DECIMAL the DECIMAL (`5` is `5.00`),
  a DATE with a DATETIME a DATETIME. Such a query used to return wrong values
  or close the connection. Branches of different widths fail with 1222
  instead of 1105.

### Fixed

- **Comparisons are sent as BIGINTs.** `n = 5`, `NOT b`, `TRUE`, `x IS NULL`,
  `BETWEEN`, `IN`, `LIKE`, `EXISTS`, and `COALESCE` or `IF` over a BOOL went
  out as `TINY`; MySQL sends every one of them as `LONGLONG`, and so does
  ElyraSQL now, over the text and the binary protocol. `NULL = 1` and a
  predicate over no rows were a `VAR_STRING` and are a `LONGLONG` too. A BOOL
  column itself, and `MIN`/`MAX` of one, stays a `TINY`, as in MySQL.
- **`UNION` gave wrong values and closed the connection.** A `UNION`,
  `INTERSECT` or `EXCEPT` took its column types from its first branch and
  kept the other branches' values as they were. `SELECT b FROM t UNION ALL
  SELECT 7` over a BOOL returned 1 for the 7, and `SELECT 1 UNION ALL SELECT
  'abc'`, a number column with a text, DATE or DATETIME mixed in, closed the
  connection. The column types are now aggregated from every branch as MySQL
  aggregates them, and the values converted to them: `n UNION 'x'` is text,
  an INT and a DECIMAL(10,2) a DECIMAL with `5.00`, a DATE and a DATETIME a
  DATETIME, and `SELECT NULL UNION SELECT 5` a BIGINT. Branches of different
  widths are MySQL's 1222 instead of 1105.

## [1.13.20] - 2026-12-12

`RETURNING` refused as MySQL refuses it, aggregates inside `IS NULL`, and
MySQL's types for expressions over aggregates.

### Fixed

- **`INSERT ... RETURNING` was ignored.** MySQL has no `RETURNING` on
  `INSERT`, `REPLACE`, `UPDATE` or `DELETE`, and refuses it as a syntax
  error. ElyraSQL accepted it, wrote the row and sent no row back, so a
  client that asked for the new id got neither the row nor an error. It
  is now refused with MySQL's 1064 (`... near 'RETURNING id' at line 1`)
  and nothing is written. `JSON_VALUE(... RETURNING type)` is unaffected.
- **An aggregate inside `IS NULL`.** `MAX(id) IS NOT NULL` was refused
  with 1235: an aggregate was evaluated per group only inside arithmetic,
  functions and `CASE`. It now is inside `IS [NOT] NULL`, `IS [NOT]
  TRUE/FALSE/UNKNOWN`, `BETWEEN`, `IN (...)`, `LIKE` and `REGEXP` too, in
  the select list, `HAVING` and `ORDER BY`.
- **The types of expressions over aggregates.** An expression over
  aggregates was typed by a rule of its own: `COALESCE(MAX(n), 0)` went
  out as VAR_STRING, `MAX(u) + 1` over a BIGINT UNSIGNED as DOUBLE,
  `COUNT(*) + 1` as DECIMAL, and `COALESCE` over a DOUBLE as text. A typed
  client (`mysql_async`, sqlx) failed to decode them as the numbers they
  are. They now have MySQL's types, from the rules views already use: an
  integer is a BIGINT, signed or UNSIGNED as in MySQL.
- **UNSIGNED in a view's column types.** A view's computed column ignored
  UNSIGNED: `u + 1` over a BIGINT UNSIGNED was `bigint`, and
  `COALESCE(u, 0)` `bigint` too. As in MySQL, integer arithmetic with an
  UNSIGNED operand is `bigint unsigned`, as are `ABS(u)` and `u DIV 2`,
  and a common type of UNSIGNED and signed integers (`COALESCE`, `IF`,
  `GREATEST`, `CASE`) is a `decimal(20,0)`.

### Upgrading

- No change to the database file and no configuration changes.
- `INSERT`, `REPLACE`, `UPDATE` and `DELETE ... RETURNING` now fail with
  1064 and write nothing; they wrote the row and returned none before. A
  client that sent one should drop the clause and read the id from the OK
  packet (`LAST_INSERT_ID()`), as against MySQL.
- An expression over aggregates may be described with another type than
  before: `COALESCE(MAX(n), 0)` as a BIGINT, not a VAR_STRING;
  `COALESCE(MAX(x), 0)` over a DOUBLE as a DOUBLE; `MAX(u) + 1` over a
  BIGINT UNSIGNED as a BIGINT UNSIGNED, not a DOUBLE. These are MySQL's
  types. A client that decoded the old type as a string should decode the
  number.
- A view's computed column over a BIGINT UNSIGNED shows MySQL's type in
  `information_schema.COLUMNS` and `SHOW COLUMNS`: `bigint unsigned` for
  `u + 1`, `decimal(20,0)` for `COALESCE(u, 0)`.

## [1.13.19] - 2026-12-12

The row alias of `INSERT ... ON DUPLICATE KEY UPDATE`, as Laravel writes
every upsert.

### Fixed

- **The row alias of `INSERT ... ON DUPLICATE KEY UPDATE`.** MySQL 8.0.19's
  `INSERT INTO t (a, b) VALUES (?, ?) AS new ON DUPLICATE KEY UPDATE
  b = new.b`, which replaces `VALUES(b)` (deprecated since 8.0.20), was
  refused with 1054 (`unknown column: new.b`). Laravel writes it for every
  upsert on a MySQL connection, its database session and cache stores
  among them, so with `SESSION_DRIVER=database` every request failed. The
  alias now names the inserted row, as in MySQL: `new.col` is the value
  that would have been inserted, column aliases (`AS new(x, y)`) name the
  inserted columns and can stand alone, and `INSERT ... SET` takes the
  alias too. MySQL's errors come with it: 1054 for a column the row does
  not have (only the inserted columns are in it), 1052 for a bare name the
  table and the row both have, 1353 for a wrong number of column aliases,
  1066 for an alias that is the table's name.

### Upgrading

- No change to the database file and no configuration changes.
- A row alias was ignored before: an upsert that used it failed, and one
  that had it without using it ran as if it were not there. Such an upsert
  is now checked as MySQL checks it: a bare column name in the update
  (`AS new ON DUPLICATE KEY UPDATE v = v + 1`) is ambiguous (1052) --
  qualify it with the table's name -- and an alias that is the table's own
  name is refused (1066).

## [1.13.18] - 2026-12-12

Prepared statements over outer joins and beside correlated subqueries, and
queries of several statements, as MySQL answers them.

### Fixed

- **An outer join closed a prepared statement's connection.** A NOT NULL
  column on the side of a LEFT, RIGHT or FULL JOIN that can be left without
  a row kept its NOT_NULL flag, and when a row had no match, the binary
  protocol (`COM_STMT_EXECUTE`, which `mysql_async`, sqlx, JDBC with
  `useServerPrepStmts` and mysql-connector's prepared cursors use) refused
  the NULL and closed the connection. Such a column is now nullable, as in
  MySQL -- also through a derived table, and in a `UNION` whose later
  branch has the NULL -- and a NULL is never refused at the wire.
- **Types beside a correlated subquery.** In a select list with a
  correlated subquery, DATE and DECIMAL columns, and the subquery's own
  `SUM()`, `MAX(date)` or arithmetic over it, were sent as VAR_STRING and
  text values, so a typed client failed to decode them. They now have
  their types, as in MySQL, with or without a join.
- **Queries of several statements.** `SET FOREIGN_KEY_CHECKS = 0; DROP
  TABLE a, b`, as Laravel's `migrate:fresh` sends it, failed with 1064: a
  query starting with `SET` was read as one `SET` statement, and the
  statements after it did not run. A query of several statements also
  answered with the first statement's result only. Each statement now runs
  on its own and sends its result, as in MySQL, and an error ends the
  query, the statements after it not run.

### Security

- **serde_json 1.0.157**, for RUSTSEC-2026-0649, RUSTSEC-2026-0650 and
  RUSTSEC-2026-0659 (1.0.154 before). The JSON column type and functions
  have their own parser; serde_json reads the requests of `elyrasql mcp`
  and the answers of an embedding provider, where a deeply nested message
  could overflow the stack.

### Upgrading

- No change to the database file and no configuration changes.
- A column from the side of an outer join that can be left without a row is
  described as nullable, as in MySQL; it was NOT NULL. A client that reads
  the flag to choose a non-optional type now gets an optional one, as
  against MySQL.
- A query of several statements now sends a result for each statement, and
  stops at the first error. A client that read only the first result and
  ignored the rest should read them all, or send the statements one by one,
  as MySQL requires too.

## [1.13.17] - 2026-12-01

`TIMESTAMP()`, `ADDTIME()`, `SUBTIME()` and `TIMEDIFF()`; columns named and
described as in MySQL; `||` with one meaning wherever it is stored.

### Added

- **`TIMESTAMP()`, `ADDTIME()` and `SUBTIME()`.** They were refused as
  unknown functions (1235). `TIMESTAMP(x)` is `x` as a DATETIME (a TIME on
  today's date) and `TIMESTAMP(x, t)` adds the time `t` to it. `ADDTIME(x, t)`
  and `SUBTIME(x, t)` give a TIME for a TIME, a DATETIME for a DATE or
  DATETIME, and text for text or a number, which is read as a time or, when
  it is one, a datetime (`ADDTIME('2024-01-15 23:00', '1:00')`). As in MySQL
  8.4, a time sum is clipped to ±838:59:59, a datetime outside years 1-9999
  is NULL, and so is a datetime given as `t`; the result has the
  fractional-second digits of its most precise argument, in the result
  metadata too, and its type when every row is NULL. Views over them get
  MySQL's column types.
- **`TIMEDIFF()`.** It was refused as an unknown function (1235).
  `TIMEDIFF(a, b)` is `a - b` as a TIME, clipped to ±838:59:59, with the
  digits of its most precise argument. As in MySQL 8.4, both are read as
  dates when either is a DATE or DATETIME and as times otherwise, and two of
  different kinds -- a time and a datetime, a DATE and a DATETIME, a TIME and
  a date -- give NULL.

### Fixed

- **The BINARY flag on dates and times.** MySQL sends every DATE, DATETIME,
  TIMESTAMP and TIME column and expression with the BINARY flag; Elyra sent
  none with it. They now have it, except `COALESCE`, `IFNULL`, `IF`,
  `NULLIF`, `CASE`, `GREATEST` and `LEAST` over a date or time, which MySQL
  describes as utf8mb4 text without the flag, and which are now sent so.

- **Column names of `NOW()`, `DATABASE()`, `USER()` and string literals.**
  Functions resolved before a query runs named their column after the value:
  `SELECT NOW()` was `CAST('2026-12-01 10:00:00' AS DATETIME)`, `DATABASE()`
  `'shop'`, `USER()` `'app@10.0.0.5'`, and `1 || 0` `1 OR 0`, so a client
  reading the row by name (`$row['NOW()']`) found nothing. A string literal
  was named with its quotes (`'ok'`, where MySQL says `ok`). Columns are now
  named as MySQL names them, also in derived tables, views, `CREATE TABLE
  ... AS SELECT` and prepared statements.

- **`||` in views, `CHECK`, generated columns and `CREATE TABLE ... AS
  SELECT`.** `||` was given its meaning -- logical OR by default, CONCAT under
  `PIPES_AS_CONCAT` -- only in SELECT, INSERT, UPDATE and DELETE; everywhere
  else it concatenated. A view's `1 || 0` was `'10'` where MySQL says 1,
  `CHECK (a || b)` let `(0, 0)` in, a generated `a || 0` was 50 for 5, and
  `CREATE TABLE t AS SELECT 1 || 0` stored `'10'`. The meaning is now fixed by
  the mode the statement ran in, as in MySQL: a view stores `OR` or
  `CONCAT()` and keeps its column names, and gives the same rows in either
  mode.

### Upgrading

- No change to the database file and no configuration changes.
- Columns are named as in MySQL: `SELECT NOW()` is `NOW()`, `DATABASE()` is
  `DATABASE()`, and a string literal is its value (`SELECT 'ok'` is `ok`, it
  was `'ok'`). Code that read such a column by Elyra's old name -- the
  `CAST(...)` text, or a literal with its quotes -- should use MySQL's name.
- Dates and times are sent with the BINARY flag and the binary charset, as
  MySQL sends them; `COALESCE`, `IF`, `CASE` and the like over one are sent as
  utf8mb4 text. A client that decides by the flag how to read a value now
  reads them as it does against MySQL.
- `||` in a new view, `CHECK`, generated column, `DEFAULT` or `CREATE TABLE
  ... AS SELECT` means OR, or CONCAT under `PIPES_AS_CONCAT`; it concatenated
  before. A view created before 1.13.17 reads its `||` in the querying
  session's mode -- OR by default -- so one that relied on concatenation
  should be recreated with `CONCAT()`. A `CHECK`, `DEFAULT` or generated
  column created before keeps concatenating, as it did; recreate it to give
  its `||` MySQL's meaning.

## [1.13.16] - 2026-11-30

Date and time strings in every form MySQL reads, and the `YEAR` column type.

### Added

- **The `YEAR` column type.** It was refused with 1235. A value written to one
  follows MySQL's YEAR rules: 1-69 is 2001-2069, 70-99 is 1970-1999, `0` is
  0000 but `'0'` and `'00'` are 2000, a fraction rounds, a date gives its
  year; out of range (1900, 2156, -1) is 1264, `'abc'` 1366 and `'2024x'`
  1265 in strict mode, and what MySQL stores without it. `YEAR(4)` is
  `YEAR`; another width is 1818. The column goes out as MySQL sends it: the
  YEAR type code, `UNSIGNED ZEROFILL`, four digits wide (`0000`), two bytes
  over the binary protocol; `SHOW COLUMNS` and `information_schema` say
  `year`. `CAST(x AS YEAR)` works, and `YEAR(d)`, `CAST(x AS YEAR)` and
  `MIN`/`MAX` of a YEAR are typed YEAR, as in MySQL (`YEAR(d)` was a
  BIGINT).

### Fixed

- **Date and time strings in MySQL's other forms.** Only `YYYY-MM-DD[
  HH:MM:SS]` and `HH:MM:SS` were read as a date or time: `'20240115'`,
  `'2024/01/15'`, `'24-01-15'`, `'2024-01-15T10:30'`, `'103000'` and
  `'1 10:30:00'` were NULL in `CAST` and every date function (`YEAR`,
  `DATEDIFF`, `DATE_ADD`, ...), never matched in a comparison, and were
  refused with 1366 by an `INSERT`. They are now read as MySQL's
  `str_to_datetime` and `str_to_time` read them, and numbers as
  `number_to_datetime` and `number_to_time` do (`CAST(20240115 AS DATE)`,
  `INSERT ... VALUES (20240115)` into a DATE, `103000` into a TIME). Text
  after the value (`'2024-01-15x'`) is dropped with the value kept in a
  `SELECT`, and refused in strict mode with MySQL's 1292 (it was 1366), or
  kept without it; a TIME beyond ±838:59:59 is clipped. A DATE compared with
  text that has a time of day compares as a datetime (`d = '2024-01-15
  10:00:00'` no longer holds for 2024-01-15); `HOUR`, `MINUTE`, `SECOND` and
  `TIME()` read their argument as a TIME (`HOUR('100:00:00')` is 100); and a
  seventh digit of a fraction rounds it (`'… 10:30:00.1234567'` is
  .123457).

### Upgrading

- No change to the database file and no configuration changes.
- Some statements now give MySQL's answers where they gave others: text such
  as `'20240115'`, `'2024/01/15'` or `'103000'` is read as a date or time
  where it was NULL or refused, so `CAST`, date functions and comparisons
  over it return values, and an `INSERT` of it succeeds; a `DATE` compared
  with text that has a time of day compares as a datetime (`d =
  '2024-01-15 10:00:00'` no longer matches 2024-01-15).
- An invalid date or time written in strict mode is now error 1292, as in
  MySQL; it was 1366. An application matching on 1366 for this should match
  1292.
- `YEAR(d)` is typed YEAR in a result (BIGINT before), as in MySQL; grouped,
  it is still an integer. A client that reads YEAR as a date by default --
  Connector/J with `yearIsDateType=true` -- now does so here, as against
  MySQL.

## [1.13.15] - 2026-11-30

`DATE`, `TIME` and `TIMESTAMP` literals, fractional seconds as in MySQL,
dates and times as numbers, `!` as NOT, and `SUM` of a comparison as an exact
DECIMAL.

### Added

- **`DATE '…'`, `TIME '…'` and `TIMESTAMP '…'` literals.** They failed with
  1235. They take every form MySQL does -- any punctuation between the parts
  (`DATE '2024/01/15'`), two-digit years (`'24-01-15'` is 2024), digits only
  (`'20240115'`, `TIME '103000'`), TIME's day prefix (`TIME '1 10:30'` is
  34:30:00), and a fraction rounded to microseconds -- in `WHERE`, `INSERT`,
  `UPDATE`, views and prepared statements alike. An invalid one (`DATE
  '2024-02-30'`, `TIME '839:00:00'`, `TIMESTAMP '2024-01-15'`) is error 1525
  before the statement runs, as in MySQL. A `TIMESTAMP` literal with a time
  zone offset is refused (1235) rather than read in the wrong zone.

### Fixed

- **`!` as NOT.** MySQL's `!x` was rewritten as text into `(NOT (x))`, which
  gave up -- and the statement failed with 1064 -- inside parentheses
  (`SUM(!b)`, `IF(!b, 'y', 'n')`), before a string (`!'abc'`) or `-1`, and
  `!!1` came out 1 where MySQL reads `!!` as one `!` (0). `!` is parsed
  now, binding as tightly as in MySQL, and its column is named `!b` as in
  MySQL rather than `(NOT (b))`. A query with `GROUP BY ... WITH ROLLUP` or
  `<<`/`>>`, which is parsed a second way, also takes `!`, `->` next to an
  operator, `MEMBER OF` and `JSON_VALUE` now.
- **Dates and times as numbers.** A DATE, DATETIME or TIME where a number
  is wanted is its number in MySQL -- `YYYYMMDD`, `YYYYMMDDHHMMSS`,
  `[-]HHMMSS`, a DECIMAL with a fraction of a second. Here `d + 0` and any
  other arithmetic on one failed with 1366; `SUM(d)`, `-d`, `ABS(d)` and
  `d & 1` were NULL, and `SUM` over a DATE column could end the connection;
  `d = 20240115` and `t > 100000` were false (the number was read as days or
  microseconds since 1970); and `CAST(d AS SIGNED)` was 2024. All now give
  MySQL's answers, through an index too.
- **`ROUND` of a DOUBLE or a string rounds half to even**, as MySQL does:
  `ROUND(2.5e0)` and `ROUND('2.5')` are 2 (they were 3), `ROUND(0.5e0)` is 0.
  `ROUND`, `FLOOR` and `CEIL` of a DOUBLE, a string or a date are DOUBLE, as
  in MySQL; they were BIGINT.
- **Fractional seconds.** A `DATETIME(n)`, `TIMESTAMP(n)` or `TIME(n)`
  column, and a plain `DATETIME` (n = 0), kept whatever fraction was written
  to it and sent six digits. MySQL rounds a written value to the column's n
  digits and sends exactly n: `'10:30:00.5'` in a `DATETIME` is 10:30:01,
  `'… 10:30:00.1256'` in a `DATETIME(3)` is `.126`. So `WHERE a = '… 10:30:01'`
  found nothing here. Now INSERT, UPDATE, `INSERT ... SELECT`, defaults and
  generated columns round as MySQL does, a column is sent with its own
  digits and reports them in the result metadata -- through views, joins,
  derived tables and `MIN`/`MAX` too -- and `CAST(x AS DATETIME(n))` /
  `TIME(n)` and the temporal literals round and report theirs. `TIME(n)` is
  declared `time(n)` (it was `time`), and a literal in the select list keeps
  its written name (`TIME '10:30:00.25'`, not its `CAST`).
- **A negative TIME printed a sign on each part.** `CAST('-10:30:00' AS
  TIME)` and a TIME column holding it read back as `-10:-30:00`, and
  `'-00:30:00'` was read as `00:30:00`, half an hour off in the other
  direction. Both now read and print as in MySQL.
- **`SUM` and `AVG` of a comparison are exact DECIMALs.** `SUM(status =
  'paid')`, `SUM(n > 4)`, `AVG(active = 1)` and the same over `AND`/`OR`,
  `IN`, `BETWEEN`, `LIKE`, `IS NULL`, `IF`, `CASE`, `COALESCE`/`IFNULL`, a
  bit operation or an integer function such as `CHAR_LENGTH` were DOUBLE,
  so a client read `2.0` where MySQL sends `2`, and `AVG` gave `0.5` for
  MySQL's `0.5000`. They are DECIMAL now, as in MySQL: at scale 0 for
  `SUM`, at scale 4 for `AVG`, and at the widest branch's scale when `IF` or
  `CASE` returns a DECIMAL (`SUM(IF(paid, amount, 0))`). The same holds as
  window functions, where `AVG` over integers (`AVG(n) OVER ()`) is now
  DECIMAL too.
- **`MIN`/`MAX` of a comparison, and a comparison of aggregates, are
  integers.** `MAX(status = 'paid')`, `MAX(IF(n > 4, 1, 0))`,
  `MAX(COALESCE(n, 0))` and `MAX(n) > 1` or `COUNT(*) = 2` in a grouped
  query came back as the string `"1"`; they are now the number 1, as in
  MySQL.


### Upgrading

- No change to the database file and no configuration changes.
- Some queries now return MySQL's answers where they returned others:
  a value written to a `DATETIME`, `DATETIME(n)`, `TIMESTAMP(n)` or `TIME(n)`
  column is rounded to its digits (`'10:30:00.5'` in a `DATETIME` is
  10:30:01); `d = 20240115` compares a date with a number as MySQL does;
  `ROUND` of a DOUBLE or a string rounds half to even (`ROUND(2.5e0)` is 2);
  `SUM`/`AVG` of a comparison and `SUM(d)` are DECIMAL, and `ROUND`/`FLOOR`/
  `CEIL` of a DOUBLE are DOUBLE, so a client reads `2` rather than `2.0`.
- A `DATETIME(n)`/`TIMESTAMP(n)` value stored before with more than n
  fractional digits is sent rounded to n, as MySQL would have stored it, but
  compares at the digits it has until written again; `UPDATE t SET c = c`
  stores it rounded. A `TIME` column in a table created before keeps the
  fraction written to it, since its declaration cannot tell `TIME` from
  `TIME(n)`; `ALTER TABLE t MODIFY c TIME(n)` makes it round.

## [1.13.14] - 2026-11-30

JSON compares as in MySQL, `->` binds as tightly as in MySQL, and `MEMBER OF`,
`JSON_VALUE` and `JSON_CONTAINS_PATH`.

### Added

- **`MEMBER OF` and `JSON_VALUE`.** Both failed with a syntax error.
  - `v MEMBER OF (doc)` tests whether `v` equals an element of the JSON array
    `doc` (or `doc` itself when it is not an array), by MySQL's JSON
    comparison: `1 MEMBER OF('[1.0]')` is 1, `'A' MEMBER OF('["a"]')` and
    `'1' MEMBER OF('[1]')` are 0.
  - `JSON_VALUE(doc, path [RETURNING type] [{NULL | ERROR | DEFAULT value}
    ON EMPTY] [{NULL | ERROR | DEFAULT value} ON ERROR])` returns the value
    at `path`, as `utf8mb4_bin` text by default, or converted to `SIGNED`,
    `UNSIGNED`, `DECIMAL(m,d)`, `DOUBLE`, `DATE`, `DATETIME`, `TIME`,
    `YEAR`, `CHAR(n)`, `BINARY(n)` or `JSON` with MySQL's rules and error
    codes (3966 for `ERROR ON EMPTY`, 1690 for `ERROR ON ERROR`).
- **`JSON_CONTAINS_PATH`.** It was missing (1235), so Laravel's
  `whereJsonContainsKey` and `whereJsonDoesntContainKey` failed. It takes
  `'one'` or `'all'` and its paths in order, as MySQL does: a NULL or a bad
  path after the answer is known is not looked at.
- **`JSON_EXTRACT` with several paths.** `JSON_EXTRACT(doc, '$.a', '$.b')`
  returns the values found as an array, NULL when none is; it was refused.

### Fixed

- **`->` and `->>` next to another operator.** `WHERE doc->'$.n' = 1`,
  `doc->>'$.name' = 'x'`, `doc->'$.n' + 1` and every other use of the JSON
  operators beside a comparison or arithmetic failed with 1366. The parser
  bound `->` more loosely than `=` and `+`, so `doc->'$.n' = 1` was read as
  `doc -> ('$.n' = 1)`. Both operators now bind more tightly than any other,
  as in MySQL, and the same queries give MySQL 8.4's results.
- **JSON comparisons.** JSON compared as text, case-insensitively. Now it
  compares as in MySQL:
  - Two JSON values compare by value and type: `1` equals `1.0`, `[1, 2]`
    equals `[1, 2.0]`, strings compare case-sensitively, and types order
    null < number < string < object < array < boolean. `ORDER BY`,
    `MIN`/`MAX`, `DISTINCT`, `GROUP BY` and `NULLIF` follow the same rules.
  - In `=`, `<>`, `<`, `<=`, `>`, `>=`, `<=>` and `IN`, a non-JSON value is
    converted to JSON first. `doc->'$.name' = 'abc'` and
    `JSON_EXTRACT(doc, '$.name') = 'abc'` now match the JSON string `"abc"`
    (they never matched), `doc->'$.active' = TRUE` matches `true`, and
    `json_col = '"abc"'` no longer matches. A BOOLEAN column compares as
    the number it is.
  - In numeric context, JSON `true` is 1 and `"12"` is 12, so
    `IF(doc->'$.active', …)` and `doc->'$.n' + 0` work. `NOT doc` is
    `doc = 0`, as in MySQL.
  - `BETWEEN`, `CASE`, `GREATEST` and `LEAST` still compare JSON as text,
    as MySQL does.
- **`->>` and `JSON_UNQUOTE` compare case-sensitively.** Their result is
  `utf8mb4_bin` text in MySQL, and so is `JSON_TYPE`'s. Here it compared
  under the default case- and accent-insensitive collation, so
  `doc->>'$.name' = 'abc'` also matched `"ABC"` and `"Abc"`, and Laravel's
  `where('doc->name', 'abc')` returned rows MySQL does not. Comparisons,
  `LIKE`, `IN`, `BETWEEN`, `REGEXP`, `STRCMP`, `ORDER BY`, `GROUP BY`,
  `DISTINCT` and `MIN`/`MAX` now use `utf8mb4_bin` for them, also through
  `CONCAT` and the other string functions that keep their argument's
  collation. A column's collation outranks it, as in MySQL
  (`doc->>'$.name' = name_col` compares under the column's), and so does an
  explicit `COLLATE`, which now applies to the whole `doc->>'$.name'`.
- **A column compared with an expression of other columns.**
  `WHERE b = UPPER(a)`, `WHERE n = m * 2`, `WHERE id = n - m` and every
  other `column = expression` whose expression names a column failed with
  1054 (unknown column). The comparison was taken for a key lookup, and its
  other side evaluated as a constant. It is now evaluated per row, as any
  other filter.
- **A JSON path's `[0]` on a value that is not an array.** MySQL reads it as
  the value itself: `JSON_EXTRACT('{"a": 1}', '$[0]')` is `{"a": 1}`, and
  `$.a[0].b` reaches `b` when `a` is an object. It gave NULL in
  `JSON_EXTRACT`, `->`, `->>`, `JSON_LENGTH` and the other reading
  functions.
- **JSON paths with a wildcard or an empty key.** `$.*` was read as a
  member named `*`, so `JSON_EXTRACT(doc, '$.*')` gave NULL and
  `JSON_SET(doc, '$.*', 1)` added a member `"*"`. A path ElyraSQL does not
  navigate (`$.*`, `$**`, `$[*]`, `$.`) is now refused with 3143, and so is
  any invalid path in `JSON_EXTRACT`, `->` and `->>`, which gave NULL.
- **Wrong number of arguments to a built-in function** gives MySQL's 1582
  (`ER_WRONG_PARAMCOUNT_TO_NATIVE_FCT`) instead of 1105.

### Upgrading

- No change to the database file; a 1.13.13 database opens in 1.13.14
  unchanged.
- No configuration changes.
- JSON comparisons now follow MySQL, so some queries return other rows than
  before -- the rows MySQL returns. `doc->'$.name' = 'abc'` now matches the
  JSON string `"abc"`; `json_col = '"abc"'` no longer does; `doc->>'$.name'
  = 'abc'` no longer matches `"ABC"`. Add `COLLATE utf8mb4_0900_ai_ci` (or
  compare `LOWER(...)`) where a case-insensitive match is wanted.
- An invalid JSON path, including the wildcards `$.*`, `$**` and `$[*]`
  that ElyraSQL does not yet navigate, is refused with 3143 in
  `JSON_EXTRACT`, `->` and `->>` instead of giving NULL.

## [1.13.13] - 2026-11-29

An aggregate inside an expression in `HAVING`, such as `ABS(SUM(x))`.

### Fixed

- **An aggregate inside an expression in `HAVING`.** `HAVING ABS(SUM(x)) > 2`,
  `HAVING CASE WHEN COUNT(*) > 1 THEN MAX(x) ELSE 0 END > 1`, and an
  aggregate under `CAST`, `BETWEEN`, `IN`, `LIKE` or `IS NULL` failed with
  "unknown column" unless the same aggregate was also in the select list. Such
  aggregates are now computed like any other in `HAVING`, with the same
  results as MySQL 8.4.

### Upgrading

- No change to the database file; a 1.13.12 database opens in 1.13.13
  unchanged.
- No configuration changes.

## [1.13.12] - 2026-11-28

The JSON functions MySQL has and ElyraSQL lacked, MySQL's JSON error codes,
and `FACET` in count order again.

### Added

- **The JSON functions ElyraSQL lacked.** `CAST(x AS JSON)`,
  `JSON_MERGE_PATCH`, `JSON_MERGE_PRESERVE` (and its old name `JSON_MERGE`),
  `JSON_ARRAY_APPEND`, `JSON_ARRAY_INSERT`, `JSON_OVERLAPS`, `JSON_SEARCH`,
  `JSON_DEPTH` and `JSON_PRETTY`, and the aggregates `JSON_ARRAYAGG` and
  `JSON_OBJECTAGG` (`JSON_ARRAYAGG` also as a window function). Each was
  checked against MySQL 8.4, results and errors alike; they were refused
  with 1235. A DATETIME or TIME put into JSON now carries its six
  fractional digits, as in MySQL (`"2024-01-02 03:04:05.000000"`).

### Fixed

- **JSON errors carry MySQL's codes.** Invalid JSON text is 3141, an invalid
  path 3143, a value that is neither JSON nor text 3146, as MySQL reports
  them; they were 1366, or not an error at all for a path `JSON_SET` and
  `JSON_REMOVE` could not read, which they ignored.
- **`FACET` lists values by count again.** Since 1.13.11 its object came
  back in JSON's key order rather than most-counted first, as documented.
- **An error code missing from the wire's table closed the connection.**
  The table panicked on a code it did not list, in the connection's task;
  such a code is now sent as 1105.

### Upgrading

- No change to the database file; a 1.13.11 database opens in 1.13.12
  unchanged.
- No configuration changes.
- JSON errors carry MySQL's codes (3141 invalid JSON text, 3143 invalid
  path, 3146 a value that is not JSON) rather than 1366; code that matched
  on 1366 for these should match the new codes. `JSON_SET`, `JSON_INSERT`,
  `JSON_REPLACE` and `JSON_REMOVE` now refuse an invalid path (3143)
  instead of returning the document unchanged.

## [1.13.11] - 2026-11-28

JSON columns store and return JSON in MySQL's normal form, and
`JSON_CONTAINS` compares numbers by value.

### Changed

- **A JSON column stores and returns JSON as MySQL does.** MySQL keeps a JSON
  document in a normal form, and that is what a client reads back; ElyraSQL
  kept the text as written. Now `'{"b":1, "a":2}'` reads back as
  `{"a": 2, "b": 1}`, as from MySQL: an object's keys in MySQL's order
  (shorter first, then by bytes) with the last of a duplicated key kept, `", "`
  and `": "` between members and no other whitespace, a number in JSON text
  read as an integer or a double (`1.50` is `1.5`, `1e2` is `100.0`), and a
  string escaped only where MySQL escapes (`\/` is `/`, `\u00e9` is `é`). A
  DECIMAL that a JSON function puts in keeps its scale (`JSON_ARRAY(1.50)` is
  `[1.50]`), as in MySQL; a DECIMAL argument used to become the string
  `"1.50"`. JSON functions given JSON text return the same normal form, and
  `JSON_KEYS` lists keys in MySQL's order. Rows stored before keep their text
  until written again; `UPDATE t SET j = CAST(j AS CHAR)` brings them to the
  normal form (it reads the text as JSON text, as inserting it again would).

### Fixed

- **`JSON_CONTAINS` compared numbers as text.** `JSON_CONTAINS('[1.0]', '1')`
  and `JSON_CONTAINS('{"n": 1.0}', '{"n": 1}')` were 0; numbers now compare
  by value, so they are 1, as in MySQL.

### Upgrading

- No change to the database file; a 1.13.10 database opens in 1.13.11
  unchanged.
- No configuration changes.
- JSON read from a JSON column now comes back in MySQL's normal form rather
  than as it was written. Rows stored before keep their text until written
  again; `UPDATE t SET j = CAST(j AS CHAR)` brings them to the normal form.
  An application that compared the column's text with the text it inserted
  should compare the values instead (`JSON_CONTAINS`, `->>`).

## [1.13.10] - 2026-11-28

JSON functions no longer drop characters outside ASCII.

### Fixed

- **JSON functions kept dropping text that is not ASCII.** The JSON parser
  copied a string one byte at a time, and each byte of a character outside
  ASCII failed to decode on its own and was dropped: `JSON_EXTRACT`, `->`
  and `->>` of `"Blåbær"` gave `"Blbr"`, `JSON_KEYS('{"ø": 1}')` gave `[""]`,
  and `JSON_SET`, `JSON_INSERT`, `JSON_REPLACE` and `JSON_REMOVE` wrote the
  document back without those characters -- so `UPDATE t SET j =
  JSON_SET(j, ...)` lost them for good. Stored JSON a function did not
  rewrite is intact. A `\uXXXX` surrogate pair (`\ud83d\ude00`, an emoji)
  is read as the one character it is; it was refused.

### Upgrading

- No change to the database file; a 1.13.9 database opens in 1.13.10
  unchanged.
- No configuration changes.
- JSON that a function wrote back before this release (`UPDATE ... SET j =
  JSON_SET(j, ...)`, `JSON_INSERT`, `JSON_REPLACE`, `JSON_REMOVE`) lost its
  characters outside ASCII then; upgrading cannot bring them back. To find
  rows that may be affected, compare with a backup or the source of the
  data. JSON inserted as text and never rewritten by a function is intact.

## [1.13.9] - 2026-11-28

MySQL compatibility fixes: found rows for Django and other ORMs, table options
in ALTER TABLE, table collations, OK info text and duplicate-key messages.

### Fixed

- **A client that asks for found rows gets them.** Django, Rails' mysql2 and
  Connector/J connect with `CLIENT_FOUND_ROWS`, which asks an UPDATE to count
  the rows it matched rather than those it changed. The flag was neither
  offered nor honoured, so an UPDATE that left its row as it was counted 0.
  Django reads 0 as "no such row": a `save()` of an unchanged model INSERTed
  it, into a duplicate-key error (1062). An UPDATE now counts its matched rows
  for such a client, an `ON DUPLICATE KEY UPDATE` that leaves a row as it was
  counts 1, and `ROW_COUNT()` follows; other clients get the changed rows, as
  before.
- **The OK packet carries MySQL's info text.** `Rows matched: 2  Changed: 1
  Warnings: 0` after an UPDATE; `Records: 3  Duplicates: 1  Warnings: 0` after
  an INSERT of several rows or from a SELECT, a REPLACE, a CREATE TABLE ...
  SELECT and an ALTER TABLE, CREATE INDEX or DROP INDEX; `Records: 3  Deleted:
  0  Skipped: 0  Warnings: 0` after LOAD DATA. Each count matches MySQL 8.4's
  for the same statements, except `Warnings:`, which is 0 (none are recorded).
  The info is length-encoded, as MySQL sends it: libmysqlclient, which the
  `mysql` client and Python's mysqlclient use, reads it that way.
- `ROW_COUNT()` after `DROP INDEX`, `ALTER TABLE ... DROP FOREIGN KEY`, a
  `CREATE FULLTEXT INDEX` and `RENAME TABLE` is 0, as after other DDL; it was -1.
- **Table options in ALTER TABLE.** `ALTER TABLE t COMMENT = '...'`,
  `AUTO_INCREMENT = n`, `ENGINE = ...`, `[DEFAULT] CHARSET` / `COLLATE`,
  `ROW_FORMAT`, `FORCE` and InnoDB's tuning options were syntax errors (1064).
  Laravel writes the first two for `$table->comment()` and `->from(n)`, and a
  phpMyAdmin dump ends each table with `ALTER TABLE t MODIFY id ...
  AUTO_INCREMENT, AUTO_INCREMENT=n`. `AUTO_INCREMENT` sets the next value, no
  lower than one past the largest the column holds, as in MySQL; `COMMENT` is
  kept, and an empty one removes it. The others change nothing here. They can
  be combined with other specifications in one statement.
- **CREATE TABLE keeps `AUTO_INCREMENT = n` and `COMMENT`.** Both were dropped
  with the other table options: the counter started at 1, so restoring a dump
  of a table whose last rows had been deleted gave their ids out again.
  `SHOW CREATE TABLE` now writes the counter and the comment back as MySQL
  does, `information_schema.TABLES` and `SHOW TABLE STATUS` show the comment,
  and `SHOW TABLE STATUS` the counter. The comment follows the table through
  `RENAME` and `CREATE TABLE ... LIKE`, and goes with `DROP`.
- **A table's collation reaches its columns.** `CREATE TABLE ...
  COLLATE=utf8mb4_bin` (or `CHARSET=binary`) was dropped with the other table
  options, so its text columns compared case-insensitively: `WHERE s = 'A'`
  matched `'a'`, and a UNIQUE key or a text primary key refused `'A'` next to
  `'a'`. As in MySQL, a text column (CHAR, VARCHAR, TEXT, ENUM, SET) that
  names neither a collation nor a character set now takes the table's, at
  CREATE TABLE and when ALTER TABLE adds or redefines it; `ALTER TABLE ...
  COLLATE` changes the table's for those, and `ALTER TABLE ... CONVERT TO
  CHARACTER SET cs [COLLATE c]` converts every text column. `SHOW CREATE
  TABLE` writes a column's `COLLATE utf8mb4_bin` and the table's
  `DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin`, which a dump left out, and
  `information_schema` / `SHOW TABLE STATUS` show the table's collation. A
  JSON column has no collation in `information_schema.COLUMNS`, as in MySQL.
  Tables created before keep their columns as they are; `CONVERT TO` gives
  them the table's collation.
- **A collation change that breaks a UNIQUE key is refused.** `ALTER TABLE ...
  MODIFY s ... COLLATE utf8mb4_0900_ai_ci` on a unique column holding `'a'`
  and `'A'` went through: the rebuilt index kept one entry for both rows, and
  a lookup by that value found only one of them. It is now MySQL's 1062,
  `Duplicate entry 'A' for key 't.us'`, and nothing changes; `CONVERT TO`
  checks the same way.
- A non-ASCII character among `ALTER TABLE` specifications or after a
  `CREATE TABLE`'s column list no longer panics the table-option parser
  (which, in a release build, stopped the server).
- **A duplicate key names its key and value, as MySQL's 1062 does.** An
  INSERT that broke any unique key said `Duplicate entry for key 'PRIMARY'`,
  an UPDATE `Duplicate entry for a unique key`, and each began with a
  `duplicate entry: ` of ours; code that reads which key was hit from the
  message -- `users_email_unique`, which field is taken -- found the wrong one
  or none. Every path now gives MySQL 8.4's text, word for word: `Duplicate
  entry 'a@x' for key 'users.users_email_unique'`, the key's columns joined by
  `-` and cut to 64 characters -- INSERT (in and out of a transaction, from
  VALUES or a SELECT), UPDATE, tables without a primary key, `ALTER TABLE ...
  ADD PRIMARY KEY` and `ADD UNIQUE`. A duplicate column name (1060) reads
  `Duplicate column name 'a'`, as in MySQL.

### Upgrading

- No change to the database file; a 1.13.8 database opens in 1.13.9
  unchanged.
- No configuration changes.
- Tables created before keep their columns' collations. A table declared with
  `COLLATE=utf8mb4_bin` (or `CHARSET=binary`) had its columns created
  case-insensitive; `ALTER TABLE t CONVERT TO CHARACTER SET utf8mb4 COLLATE
  utf8mb4_bin` gives them the table's collation (it refuses, with 1062, if
  that would merge two values of a UNIQUE key).
- `SHOW CREATE TABLE` now also writes `AUTO_INCREMENT=n`, a table `COMMENT`,
  a column's `COLLATE utf8mb4_bin` and a `_bin` table's `DEFAULT
  CHARSET=utf8mb4 COLLATE=utf8mb4_bin`, so dumps differ from 1.13.8's.
- 1062 messages are MySQL's text (`Duplicate entry 'a@x' for key
  'users.users_email_unique'`); code that matched the old wording needs it.

## [1.13.8] - 2026-11-27

Faster point lookups under concurrency; no change in behaviour.

### Changed

- **Point reads under concurrency no longer hand off their thread.** A
  primary-key or index lookup reads on the worker that runs the query; on the
  multi-threaded runtime that went through `block_in_place`, which gives the
  worker's core to another thread and wakes one, on every read. While other
  reads are in progress, it now reads straight on the worker. A read with no
  other in progress keeps the handoff: one connection on Linux in a VM was
  2.6x slower without it, so one connection answers as before.

  Linux arm64 (OrbStack, clients in the same container), queries per second:
  point lookups at 8 / 32 / 128 connections 15% / 48% / 116% more, index
  lookups at 32 connections 58%, point lookups mixed with single-row INSERTs
  at 32 / 128 connections 19% / 31%. macOS: point lookups at 8 / 32 / 128
  connections 14% / 9% / 51% more, index lookups at 32 connections 51%. One
  connection unchanged on both.

### Upgrading

- No change to the database file; a 1.13.7 database opens in 1.13.8
  unchanged.
- No configuration changes.

## [1.13.7] - 2026-11-27

Faster results of more than a few rows; no change in behaviour.

### Changed

- **Less work per row in results of more than a few rows.** Measured against
  MySQL 8.4 on the same machine, one round trip already costs the same
  (`COM_PING`, `SELECT 1`); ElyraSQL lost on the rows. The gap is narrower now:
  - A WHERE that is re-checked on many rows (an `IN` list, a range, a scan
    the indexes do not cover) is compiled once instead of interpreted per
    row, and an `IN` list of constants is compiled too: the interpreter
    evaluated every item of the list for every row.
  - `col IN (…)` on the primary key read every row twice, once to see that
    it exists and once to fetch it; it is read once.
  - A table scan decodes only the columns the query reads, into one buffer,
    and copies no key per row; a range on the primary key decodes with the
    row decoder instead of bincode's generic one, and a projection moves its
    values instead of cloning them. Text cells go to the wire without being
    copied into a new string first.

  End to end on one connection (macOS / Linux arm64): an `IN` list of 100
  primary keys 67% / 72% faster, 2 000 rows by a primary-key range 33% / 23%,
  100 rows 12% / 21%, a 100 000-row scan 19-32% / 12-19%. A single-row lookup
  is unchanged.

### Upgrading

- No change to the database file; a 1.13.6 database opens in 1.13.7
  unchanged.
- No configuration changes.

## [1.13.6] - 2026-11-27

Release binaries built from complete PGO profiles; no change in behaviour.

### Fixed

- **Release builds are trained on the whole PGO workload.** The training's
  OLTP, OLAP and late-materialisation benchmarks need `pymysql`, which the
  release workflow never installed. Each one failed at its import, and every
  release since PGO came in (#63) was trained on the four SQL dumps alone.
  The workflow installs it in a venv now, and `scripts/pgo-build.sh` stops
  if it is missing instead of training without it.
- **macOS release builds have profile data for every function.** ld64's
  dead stripping dropped the profile records of functions inlined
  everywhere in the instrumented build, about 5,000 of them, and 191
  functions of the release build had no profile data. Among them were
  `Storage::apply_validated_batch` and `QualifierNormalizer::post_visit_query`.
  The instrumented build is linked without `-dead_strip` now
  (`scripts/link-keeping-profiles.sh`), and 0 functions are left without
  data. Measured on macOS against the 1.13.5 binary, with both fixes:
  `ORDER BY ... LIMIT` +6-9%. Point lookups, joins, inserts and `DISTINCT`
  are the same within the noise.
- Both concern the release binaries (the `.tar.gz` downloads). The Docker
  image is built without PGO, as before.

### Upgrading

- No change to the database file; a 1.13.5 database opens in 1.13.6
  unchanged.
- No configuration changes.

## [1.13.5] - 2026-11-26

Dependency updates; no change in behaviour or speed.

### Changed

- **Dependencies updated.** `tokio` 1.53.2 → 1.54.1, `ureq` 3.4.2 → 3.5.2
  (the `ai_embed()` HTTP client), `rustls-pki-types` 1.15.1 → 1.16.0, and
  patch releases of `regex`, `libc`, `crc32fast`, `anyhow`, `clap`,
  `serde_json`, `rustix`, `itoa` and `pin-project-lite`; `proptest` 1.12.0
  for the tests. tokio 1.54 needs Rust 1.85, below the documented minimum
  of 1.88. Measured end to end against 1.13.4, reads and writes are the
  same within the noise.

### Upgrading

- No change to the database file; a 1.13.4 database opens in 1.13.5
  unchanged.
- No configuration changes.

## [1.13.4] - 2026-11-26

A SELECT is no longer copied before it runs unless its qualifiers change:
primary-key lookups are 8-10% faster in the engine, 1-4% end to end.

### Changed

- **A SELECT is copied only when its qualifiers change.** Before running, a
  SELECT's column qualifiers are normalized (`t.id` to `elyra.t.id`), once
  before view expansion and once after, and its views expanded; each of the
  three cloned the whole query first, at 0.39 µs a clone for a primary-key
  lookup. A read-only walk with the normalizer's own logic now decides
  whether anything would change or be refused, and the query is copied only
  then; view expansion copies it only when its FROM names a view. In the
  engine: lookups +8-10%, `firstWhere` +7-10%, `paginate` +6-11%, `count(*)`
  +2-4%. End to end, where a lookup takes about 33 µs: +1-4% for reads.

### Upgrading

- No change to the database file; a 1.13.3 database opens in 1.13.4
  unchanged.
- No configuration changes.

## [1.13.3] - 2026-11-26

Faster planned queries: a prepared statement or a text query's shape checks
its columns once per schema instead of on every execution. Primary-key
lookups are 5-17% faster end to end with one client.

### Changed

- **A planned SELECT checks its columns once per schema.** Before a SELECT
  runs, every column it names is resolved against the schemas of its tables
  and views, so an unknown qualifier is refused (1054) instead of matching a
  column of the same name. A plan (a prepared statement, or a text query's
  shape) ran that check again on every execution, although its parameters
  are values and never names: 4.7 of a primary-key lookup's 18 µs in the
  engine. A plan now records the schema it passed against and checks again
  only after a schema change, in another database, or in a transaction that
  changed the schema or began before a change. Through either protocol with
  one client: point lookups +5-17%, `count(*)` +9-11%, a 10-row range
  +7-13%, a lookup with two parameters +13-17%; with eight, +5-11%. Writes,
  which do not take the check, are unchanged.
- **A statement is handed to execution boxed.** It is 1.9 KB, and held by
  value it was copied into each future from `run_statements` down to
  `execute_stmt`: about half of the 18 KB future allocated and copied for
  every statement. That future is now 8.7 KB. In the engine, a primary-key
  lookup is 9% faster (0.6 µs), `firstWhere` 4%, `paginate` 3.6%; end to
  end, where a lookup takes about 33 µs, that is 1-2%, within the noise.

### Upgrading

- No change to the database file; a 1.13.2 database opens in 1.13.3
  unchanged.
- No configuration changes. `ELYRASQL_PLAN_CACHE=off` still turns plans off,
  and the column check with them.

## [1.13.2] - 2026-11-26

A security fix for `COM_CHANGE_USER`, and `COM_RESET_CONNECTION`, which
reset nothing.

### Fixed

- **`COM_CHANGE_USER` authenticates the new user.** It was answered with an
  OK and nothing else: the client believed it had changed user, while the
  session went on as the old one, with its privileges, and no password was
  checked. A connection that switches between accounts ran the second
  account's queries with the first one's rights. The new user is now
  authenticated as in the handshake and gets a new session; a wrong password
  is refused (1045) and ends the connection.
- **`COM_RESET_CONNECTION` resets the session.** It was answered with an OK
  and nothing reset, and `mysql_async`'s pool (among others) sends it every
  time it takes a connection back: the next user of a pooled connection got
  the last one's user variables, `sql_mode`, `LAST_INSERT_ID`, SQL-level
  prepared statements and table locks -- and an open transaction. It now
  starts the session afresh, keeping the user and the database, as MySQL
  does.

### Upgrading

- No change to the database file; a 1.13.1 database opens in 1.13.2
  unchanged.
- **Security:** in earlier versions a client that sent `COM_CHANGE_USER`
  kept the first user's privileges, and the new user's password was not
  checked. Upgrade if any client switches accounts on a connection.
- A pooled connection that a client reset could carry an open transaction
  into its next use, and a later `COMMIT` there committed the earlier
  user's writes.

## [1.13.1] - 2026-11-25

SQL-level prepared statements, and a fix for negative variables after a
minus, which answered wrong without an error.

### Added

- **SQL-level prepared statements**: `PREPARE name FROM 'text' | @var`,
  `EXECUTE name [USING @a, ...]` and `{DEALLOCATE | DROP} PREPARE name`. They
  failed with a syntax error. As in MySQL they are per connection, share
  `max_prepared_stmt_count` (`ELYRASQL_MAX_PREPARED_STMTS`) with the binary
  protocol's, do not commit a transaction, and report MySQL's errors (1243,
  1210, 1295, 1065). A SELECT, INSERT, REPLACE, UPDATE or DELETE is parsed
  at PREPARE and planned as a binary prepared statement is.

### Fixed

- **A negative user variable after a minus no longer starts a comment.**
  `SET @b = -2; SELECT 3-@b` substituted `3--2`, and `--` began a comment:
  it answered 3, without an error. The same held for a procedure's local
  variables and a trigger's `NEW`/`OLD` values.

### Upgrading

- No change to the database file; a 1.13.0 database opens in 1.13.1
  unchanged.
- A trigger or procedure that subtracted a negative local variable or
  `NEW`/`OLD` value (`3-v` with `v = -2`) computed the wrong result in
  earlier versions; data it wrote may need checking.

## [1.13.0] - 2026-11-25

Query plans: a prepared statement is parsed once, and a text query once per
shape in a cache shared by all connections -- Laravel's queries included,
through PDO's emulated prepares. Primary-key lookups are 8-18% and small
ranges 14-24% faster end to end with one client, through either protocol.

### Changed

- **Prepared statements are parsed once, at prepare time.** Every
  `COM_STMT_EXECUTE` used to put its parameters into the statement's text as
  literals and run it as a new query: the text passes and a full parse each
  time, about 30% of a primary-key lookup's time in the engine. A SELECT,
  INSERT, REPLACE, UPDATE or DELETE is now parsed when it is prepared, and
  each execution puts its parameters into the parsed statement. Through the
  binary protocol with one client: point lookups +8-17%, a lookup with two
  parameters +21-27%, a 10-row range +18-24%; writes, bound by their commit,
  are unchanged within the noise. Statements it does not take (`@`
  variables, `SELECT ... INTO`, `CALL`, SHOW, more than one statement, ...)
  run as before.
- **Text queries are planned once per shape.** A client that writes its
  values into the SQL -- PHP's PDO with its default emulated prepares, so
  Laravel -- sent each query through the text passes and a full parse. The
  values are now taken out (`... where id = ?1 limit ?2`), each shape is
  planned once in a cache shared by all connections (1024 shapes), and each
  query puts its own values into the plan. In the engine, Eloquent's
  queries are 20-31% faster (`find`, `firstWhere`, `count`, `paginate`,
  `exists`, an INSERT), an UPDATE 8%. Through the text protocol: lookups
  +8-16%, `count(*)` +6-17%, a 10-row range +14-16%; writes unchanged within
  the noise. `ELYRASQL_PLAN_CACHE=off` turns plans off, for prepared
  statements too.

### Fixed

- **`lock in share mode` inside a string is no longer rewritten.** The
  rewrite to `FOR SHARE` replaced the words wherever they were, so `INSERT
  ... VALUES ('lock in share mode')` stored `for share`. Only the clause is
  rewritten now.
- **A negative parameter after a minus no longer starts a comment.**
  `SELECT ?-?` with 3 and -2 became `3--2`, and `--` began a comment: it
  answered 3, without an error. `-?` with -4 failed to parse.

### Upgrading

- No change to the database file; a 1.12.21 database opens in 1.13.0
  unchanged.
- Plans are on by default and answer as the text path did;
  `ELYRASQL_PLAN_CACHE=off` turns them off.
- Rows written by an earlier version with `lock in share mode` in a string
  value hold `for share` instead.

## [1.12.21] - 2026-11-25

Fixes from a review of 1.12.19-1.12.20, most of them for Raft clusters, and
release binaries that finally get profile-guided optimization's full effect.


### Changed

- **`WITH RECURSIVE` keeps its working rows in memory**, as a relation of
  the statement, instead of a table in storage: a 1,000-step CTE 191 -> 29 ms
  (7.5 s in 1.12.19), a 5,000-node tree walk 65 -> 35 ms. It no longer
  empties every session's schema caches, and its rows can no longer end up
  in a replica's or a Raft follower's copy.
- **Release binaries get the full benefit of profile-guided optimization.**
  The profile was recorded from a build without `--target` and applied to
  the release build with it; `--target` changes every symbol name, so about
  11,000 functions found no profile data and most of the binary was built
  as if without PGO. The profile is now recorded with the same `--target`
  (0 functions without data). Measured on Linux arm64 against a build
  without PGO: `ORDER BY ... LIMIT` +17-27%, `GROUP BY` +14-16%, `DISTINCT`
  +12%, inserts +11%, joins +6-15%; point lookups unchanged.
- **Point reads inside a transaction no longer go through a thread pool**
  (up to 64 keys at a time), as autocommit reads stopped doing in 1.12.20;
  a read the transaction's own writes answer entirely reads nothing.
- `cargo build --target aarch64-unknown-linux-musl` works from a checkout:
  `.cargo/config.toml` sets the flag jemalloc needs there, as CI does.

### Fixed

- **`COMMIT` of a transaction that wrote nothing succeeds on a Raft
  follower.** It went through the write path all the same: on a follower,
  which may not propose, it failed with "not the leader" -- every read-only
  transaction, `START TRANSACTION READ ONLY` included -- and on the leader
  each one was a Raft entry with its sync. It now ends without a write.
  (Serializable transactions, which validate what they read, are as before.)
- **`WITH RECURSIVE` in a transaction no longer makes it a write.** Its
  working table was written through the transaction, so its COMMIT was a
  write too.
- **A Raft leader that stops leading stops its snapshot transfers.** One
  left running could send a follower parts while the next leadership's
  transfer did; the follower refused one of them. And a follower logs that
  it installed a snapshot before it answers queries again.

- **A schema change committed while a transaction reads the schema can no
  longer leave the old schema cached for every session.** A transaction
  that may use the schema cache checked that, then loaded the cache's
  generation. A view, grant or table definition committed in between was
  read from the transaction's older snapshot and cached under the new
  generation: every session saw the old one until the next schema change.
  The generation is now loaded before the check.
- **A Raft node that caught up from a snapshot applies a later
  `ALTER TABLE ... ADD PRIMARY KEY`.** Since 1.12.20 a table's write counter
  is moved on from what each node stores; a snapshot left it at the
  follower's own value plus one instead of the leader's. `ADD PRIMARY KEY`
  on a table without one checks that counter, so it was applied on the
  leader and refused on that follower, which went on without the key. A
  snapshot now sets write counters exactly, as it sets id counters.

### Upgrading

- No change to the database file; a 1.12.20 database opens in 1.12.21
  unchanged.
- Raft clusters that ran 1.12.20: a node that caught up from a snapshot
  under 1.12.20 may hold a table write counter that differs from the
  leader's, until its next snapshot. If `ALTER TABLE ... ADD PRIMARY KEY` ran
  on such a cluster, check `SHOW CREATE TABLE` on every node; a node without
  the key is brought back by stopping it, removing its data directory and
  starting it again, so that it catches up from a snapshot.

## [1.12.20] - 2026-11-24

Performance work from the review's phase A, each change measured before and
after (and two of its suggestions left out where the measurement did not
bear them out), and the bugs that measuring turned up. The Linux binaries
and the Docker image are many times faster under concurrent load; TLS result
sets 2-11x; `WITH RECURSIVE` up to 44x.

### Changed

- **The Linux binaries and the Docker image are many times faster under
  load.** They are static musl builds, and musl's memory allocator does not
  scale across threads: queries spent most of their time waiting for it, and
  more connections made the server slower. They now use jemalloc. Measured
  in Docker (Linux, 18 cores) on 100k/200k-row tables:

  | | before | now |
  |---|---|---|
  | primary-key lookup, 32 connections | 3,910/s | 59,332/s |
  | `GROUP BY` over 100k rows, 1 connection | 16/s | 425/s |
  | `GROUP BY` over 100k rows, 32 connections | 7/s | 937/s |
  | join + `GROUP BY`, 32 connections | 1/s | 61/s |
  | `ORDER BY ... LIMIT 10`, 32 connections | 3/s | 678/s |
  | single-row `INSERT`, 32 connections | 5,083/s | 22,000–26,000/s |

  Memory at peak under that load went from 0.9 to 1.6 GB, and is handed back
  within seconds once idle (back to 180 MB within 30 s). mimalloc was as fast
  but held 3.4 GB at peak and kept most of it. macOS keeps its own allocator,
  which was already fast there.

- **Result sets over TLS are 2-11x faster.** Each row was written to the
  TLS stream on its own: a record and a socket write per row. Writes are
  now buffered and sent once per command, as without TLS, and TLS is about
  as fast as a plain connection (2,000 rows: 398 -> 855/s on one connection,
  347 -> 3,738/s on eight; 100k rows: 13.8 -> 27.3/s). The MySQL listener
  also sets `TCP_NODELAY`, as MySQL does.

- **Large result sets are 1.3-1.7x faster to send.** Every row is a packet,
  and every packet was built in a new buffer grown from nothing; the buffer
  is now reused. Integers in rows are formatted with `itoa` and floats on
  the stack instead of in a new string each. The bytes sent are the same.
  100k rows of integers: 33 -> 57/s on one connection, 111 -> 171/s on
  eight; of floats: 28 -> 44/s; of text: 28.5 -> 38.5/s.

- **`SELECT DISTINCT` is up to 1.6x faster with several connections.** It
  read a configuration limit from the environment for every distinct row,
  and an environment lookup takes a process-wide lock: 98 -> 160 queries/s
  for a DISTINCT over 100k rows on eight connections, 47 -> 53 on one. A
  merge join did the same for every joined row. Both read it once per query.

- **`GROUP BY`, `DISTINCT` and joins on DATE, DATETIME, TIME and binary
  columns are 1.2-2.5x faster.** Their grouping key was the value's debug
  text, a new string per row; it is now its binary value. `GROUP BY` on a
  DATE column over 100k rows: 70 -> 172 queries/s; `COUNT(DISTINCT
  datetime)`: 123 -> 172/s; `GROUP BY` on VARBINARY: 85 -> 100/s.

- **Point lookups and single-row inserts are faster on one connection.**
  Every key read went to a thread pool and back, which cost more than the
  read itself. A point read and a read of up to 64 keys now run where they
  are asked for. On Linux (median of 5-8 rounds): primary-key lookups
  10,230 -> 12,084/s (+23%), index lookups +14%, single-row INSERTs
  2,170 -> 3,046/s (+40%); unchanged at 8 and 32 connections.

- **`WITH RECURSIVE` is up to 44x faster.** Each iteration wrote its working
  table as ordinary data, with an fsync each: a 1,000-step CTE took 7.5 s,
  now 172 ms; 100 steps 792 -> 41 ms; walking a 5,000-node tree 141 -> 65 ms.

### Fixed

- **`WITH RECURSIVE` runs on a Raft follower, and its working table stays
  on the node that runs it.** The working table was written as replicated
  data: every iteration went into the binlog, to every replica and, in a
  cluster, through the Raft log -- and on a follower, which may not propose,
  the query failed with "not the leader". It is now written on the node
  alone, without a sync.
- **A table's write counter moves on with every write.** Caches built from a
  table (a vector index, a materialized view's freshness) are valid while
  its counter has not moved. Each statement read the counter and wrote it
  back plus one, outside conflict validation, so concurrent writes wrote
  the same value: 320 inserts from eight sessions moved it on 41 times.
  Storage now makes the increment in the write transaction. A stale result
  was not reproduced (most such writes commit together), but the counter
  was wrong.
- **A replica keeps replicating when its primary is killed or restarted.**
  A stream that was reset rather than closed -- which a killed primary
  often does -- stopped replication, and the replica process exited (code
  75) without its data marked for anything; a supervisor restarting it got
  it going again, without one it stayed down. It now reconnects and resumes,
  as it did when the stream was closed.
- **Clients that send their TLS hello right behind the SSL request can
  connect over TLS.** The server handed the TLS handshake the SSL request a
  second time, and the handshake failed with a decode error. The `mysql`
  command-line client waits between the two and was not affected;
  `mysql_async` (and so Rust clients built on it) could not connect with TLS
  at all.
- **A Raft leader deposed by another node's election answers the writes it
  was waiting on.** A leader that learned of a later term from a vote request
  became a follower without a word to its clients: their writes waited with
  no answer, and the node went on reporting itself as the leader. Those
  writes are now refused with `commit not confirmed`: their outcome is
  unknown, since the next leader may still commit them. A leader deposed by a
  replication reply already refused them, but also went on reporting itself
  as the leader.
- **A port the server cannot listen on is named.** Startup failed with
  `Address already in use` alone; it now says which address and what for
  (MySQL clients, replication, the Raft control plane or metrics).

### Upgrading

- No change to the database file; a 1.12.19 database opens in 1.12.20
  unchanged.
- The Linux binaries and the Docker image use jemalloc. Under heavy
  concurrent load the server can hold more memory at peak than before (in
  the measurement 1.6 GB against 0.9 GB), and hands it back within seconds
  when the load stops. Size container memory limits by the peak.
- A write whose Raft leader was deposed before it could confirm the commit
  fails with `commit not confirmed` instead of waiting; its outcome is
  unknown (the next leader may still commit it), as after a timeout.

## [1.12.19] - 2026-11-23

Fixes from a second review of 1.12.17–1.12.18, and two performance problems
found while fixing them: writes with `ELYRASQL_SYNC=normal` or `--binlog`
are 2–7x faster on Linux, and autocommit UPDATE/DELETE up to 6x faster in a
database with many tables.

### Fixed

- **A new database with a binlog no longer loses its first commits in a power
  loss.** With `--binlog` the data file is synced only by the periodic flush
  (`ELYRASQL_SYNC_INTERVAL_MS`), and what it lacks after a crash is replayed
  from the binlog -- from the position the database records with its data.
  A new database recorded that position only with its first commit, so when
  the machine went down before the first flush the file came back empty and
  without it, and nothing was replayed: up to 200 ms of acknowledged commits
  were lost. The same held for a database from before 1.12.18, once. The
  position is now written durably at open, before any commit. An empty data
  file whose binlog holds the whole history from LSN 1 -- what that loss left
  behind -- gets it back at the next start.
- **`elyrasql cluster` and `elyrasql replica` migrate their data at start, as
  `serve` does.** They skipped the migrations a new version runs on an
  existing file before accepting connections, so a cluster node or a resumed
  replica upgraded from before 1.12.17 kept indexes over FLOAT/DOUBLE and
  binary columns that held none of their rows: `ORDER BY price LIMIT 10`
  returned nothing there, while it worked on a server started with `serve`.
- **A SELECT streamed outside a transaction reads one state of the table.**
  Its rows were read a part at a time (1024 rows), each part in a read
  transaction of its own, so commits that landed while the rows were sent
  showed in the later parts: a transfer from a row already sent to one not
  yet sent was counted twice, and the rows added up to a state the table was
  never in. The scan now reads every part from one snapshot taken when the
  statement began, as a transaction does.
- **A new replica is copied from one state of the primary, and refuses
  queries until the copy is complete.** The primary sent its keyspace page by
  page, each page read in a read transaction of its own, so the copy mixed
  states the database went through while it was sent (the writes streamed
  afterwards made it right in the end). It now sends one snapshot. And the
  replica answered queries from empty or partly filled tables meanwhile, as
  if the primary held no rows; it now refuses them ("this replica is copying
  the primary's data"), clients' connection setup included, until the copy
  ends.
- **A Raft snapshot sets AUTO_INCREMENT counters to the leader's.** A write
  only moves an id counter forward unless it deletes it, so a follower that
  installed a snapshot kept its own counter where the leader's was lower --
  a `TRUNCATE` on the leader since the follower fell behind -- and the two
  nodes went on with different counters.
- **A TRUNCATE or DROP applied for another node resets the AUTO_INCREMENT
  allocator too.** On a Raft follower or a replica the write arrives through
  storage, not through a statement, and the in-memory allocator did not hear
  of it: once that node led, it went on from the table's old values -- which
  a `TINYINT` or `SMALLINT` key could overflow. Storage now counts every
  deletion of an id counter, however the write arrived, and an allocator
  whose counter was reset starts again from what is stored.
- **DROP TABLE takes the table's partitioning and statistics with it.** They
  stayed behind, and a table created later under the same name inherited
  them: `SHOW CREATE TABLE`, `information_schema.PARTITIONS` and mysqldump
  gave it the dropped table's `PARTITION BY`, and the planner its
  statistics.
- **A replica's catch-up and a restart's binlog recovery read only the
  segments they need.** They read every binlog segment into memory to keep
  the last few records; they now read back from the newest segment as far as
  the first record they need, so a damaged segment far back no longer stops
  them either. `elyrasql replay` reads one segment at a time and applies
  1000 records per transaction instead of one commit per record.

### Changed

- **`ELYRASQL_SYNC=normal`, and `--binlog`, no longer sync the data file on
  every commit on Linux.** Commits meant to be made durable by the periodic
  flush were committed with redb's `Durability::Eventual`, which in redb 2.6
  still syncs the file on each commit: a full `fdatasync` on Linux (a cheaper
  barrier on macOS). `normal` was therefore no faster than `full` on Linux,
  and with `--binlog` each group paid two syncs, the binlog's and the data
  file's, where one was documented. They now commit with `Durability::None`
  and the periodic flush makes them durable. Measured on Linux (OrbStack,
  `INSERT`s, 1 / 8 clients): `normal` 806 / 4040 to 5555 / 10714 per second;
  `full` with `--binlog` 345 / 1557 to 952 / 3080, now the same as without a
  binlog. `full` without a binlog is unchanged.

  In `normal` mode a crash of the **process** now loses the commits since
  the last flush (up to `ELYRASQL_SYNC_INTERVAL_MS`), as a crash of the
  machine already did -- as with PostgreSQL's `synchronous_commit=off`. With
  `--binlog` a process crash loses nothing: the binlog is written through
  to the operating system per commit and replayed at the next start. Pages
  that commits between two flushes replace are freed only by the next flush,
  so under a heavy update load the file can hold a few tens of MB more.
- **An autocommit UPDATE or DELETE no longer reads every table's definition.**
  Since 1.12.17 such a statement runs as a transaction of its own, and the
  schema caches -- table definitions, triggers, the foreign keys referencing
  a table -- were skipped inside any transaction: each UPDATE and DELETE read
  the definition of every table in the database to find the foreign keys
  pointing at its own. With 200 tables an UPDATE by primary key took 4.4 ms
  instead of 0.7 ms (0.5 ms instead of 0.24 ms with one table). A
  transaction now uses the caches while no schema change was committed
  since it began and it made none itself; a SERIALIZABLE one still reads
  past them.

### Upgrading

- No change to the database file; a 1.12.18 database opens in 1.12.19
  unchanged.
- `ELYRASQL_SYNC=normal` without a binlog: a crash of the process, not only
  of the machine, can now lose the commits since the last background flush
  (up to `ELYRASQL_SYNC_INTERVAL_MS`). Use `full`, or add `--binlog`, where
  that matters. Under a heavy update load the file can hold a few tens of MB
  more between flushes.
- A replica refuses queries -- client connection setup included -- while it
  copies the primary's data, instead of answering from empty tables.
- `elyrasql cluster` and `elyrasql replica` run the start-up migrations: a
  node or replica upgraded from before 1.12.17 fills in its FLOAT/DOUBLE and
  binary indexes at its first start.

## [1.12.18] - 2026-11-23

Durability of the binlog, replicas and Raft clusters (P0-5 of the technical
review): no acknowledged write is lost or invented on a crash, a restart or a
failing disk, a restarted replica resumes, and a Raft node that is far behind
catches up from a snapshot. Raft cluster writes are 2-2.7x faster.

### Fixed

- **The binlog can no longer miss a committed write.** It was appended after
  the data commit and only flushed, not fsynced, so a crash at the wrong
  moment could keep a write in the database that the binlog never recorded.
  Replicas catching up from the binlog and point-in-time restores would then
  silently miss it. If an append failed, the error was only logged, and the
  client was told the commit succeeded. Each group is now written to the
  binlog before its data commit and is durable no later than it. A binlog
  error fails the commit. Records the database lacks after a crash are
  applied at the next start.
- **A crash during a binlog write no longer breaks the binlog.** A partial
  record at the end of a segment made the binlog unreadable for replay and
  replica catch-up, and it reset the LSN counter to 0. Records now carry a
  CRC32, and a partial record at the end is cut off at start.
- **The LSN counter no longer restarts at 0 after two restarts without a
  write.** Every start opens a new segment, and the counter was read from the
  newest segment only, which was empty.
- **A restarted replica resumes instead of copying the whole database
  again.** It deleted its data file on every start, although it records the
  last LSN it applied and the primary can stream what it missed from its
  binlog. It now resumes, and bootstraps from scratch only when its data
  cannot be continued.
- **A replica no longer keeps rows its primary deleted.** When a reconnecting
  replica received a full snapshot, it applied it over its existing data.
  That happened whenever the primary could not stream what it missed: the
  primary restarted without a binlog, or the replica had been bootstrapped at
  LSN 0. The snapshot added and updated rows but removed none, so rows deleted
  on the primary in between stayed on the replica for good: 100 rows against
  the primary's 50, with no error. A full snapshot is now applied only to an
  empty file. A replica that needs one while running marks its data
  (`<data>.resync`) and exits with code 75, and the next start bootstraps it
  again. So does a replica whose snapshot stream breaks halfway.
- **A Raft follower far behind is reached in one step, not one entry per
  round.** A leader whose entries a follower refused went back one entry at
  a time. When that follower was needed for the quorum -- with another one
  receiving a snapshot -- the leader lost its lease before it got there, and
  each new leader started over from the end of its log: writes stalled for
  good (found by the new chaos test). A follower now says how far back the
  logs may still agree -- the end of its log, or the entry before the term
  they disagree on -- and the leader goes there at once.
- **A Raft node that hears from no leader no longer deposes the one there
  is.** A node not yet added to the cluster, or cut off from it, stood for
  election every timeout, each time in a higher term; every peer took that
  term on, and the leader stepped down for it. One such node deposed the
  leader every second or two, so a membership change could be lost and a
  snapshot transfer to the new node never finished (found by the new chaos
  test). A node now asks first whether a majority would vote for it
  (Raft's PreVote), which nodes refuse while they have a leader, and stands
  only then.
- **A Raft follower no longer reports entries it does not share with the
  leader as matched.** After appending, it reported the end of its log, so a
  tail left from an earlier term, beyond what the leader had sent, counted
  as the leader's entries: the leader could count the follower toward a
  quorum for entries it did not hold. It now reports what it was sent.
- **A restarted Raft node no longer applies entries a second time.** Only
  the log was kept across a restart, not how far the database had applied
  it: a node started at the last compaction and applied every entry after it
  again, on top of the state those entries had already produced. A write
  that had been refused as a conflict could then succeed, and the node
  diverged from the others. The index of the last applied entry is now
  stored in the same transaction as the entries (`meta::raft::applied`), and
  a node goes on from there.
- **A Raft node no longer counts an entry as applied before it is stored.**
  Committed entries were handed out and counted as applied before the
  database had them, and a follower ignored the results: an entry the
  database failed to store was lost on that node. They were also submitted
  as separate writes, so when one group of writes failed a later one could
  still land, out of order. Now a batch of entries is stored in one
  transaction, in order, with the applied index; one that cannot be stored
  leaves nothing behind and is tried again at the next round or heartbeat.
- **Looking up an entry in the Raft log no longer searches the whole log.**
  Applying a long run of entries, as a node does catching up, was quadratic
  in the length of the log.
- **A Raft node no longer acknowledges what it could not write to disk.**
  Writes of the Raft log, its compaction boundary and the election state were
  best effort: a failed one was logged at most, and the node went on as if
  it had succeeded. A follower acknowledged entries it had not stored, a
  leader counted itself toward their quorum, and a vote lost in a failed
  write let a restarted node vote twice in one term. With one of three nodes
  down, a write was acknowledged with only one node holding it on disk. Now
  a leader that cannot write its log steps down, a follower that cannot
  store entries or its term does not answer, and a node votes and stands for
  election only once its vote and log are on disk. After a failed write the
  log file is rewritten whole, as a failed fsync can leave pages the kernel
  will not write again.
- **A leader counts itself toward a quorum only with entries on its disk.**
  Entries proposed after its last sync were already counted, so an entry
  could be committed with fewer durable copies than a majority.
- **A Raft log cut off by a crash loses only the cut-off write.** The
  partial record stayed in the file and the next entries were appended after
  it; on the next start its length swallowed them, and the log read back as
  a few entries and garbage. The tail is now dropped and the file rewritten.
- **A Raft log or election state that cannot be read stops the node.** It
  started with an empty log or no vote instead, and could vote and
  acknowledge as if it had never stored anything.
- **An unchanged term is no longer written on every `AppendEntries`.** Each
  heartbeat and replication round rewrote and fsynced the election state
  on every follower.
- **A cluster node that needs compacted log entries no longer counts toward
  a quorum.** The Raft log is compacted once every member has an entry, so a
  node added later needs entries that no node still has. The leader sent it
  the log's tail. The node accepted it but could apply none of it, since it
  had no first entry, and still reported the tail as matched. The leader then
  counted a node with an empty database toward its majority: with four
  members and one down, writes were acknowledged by "three" nodes, one of
  them empty, and that node could later be elected leader. A follower now
  refuses entries that do not continue its log without a hole, and the
  leader sends it a snapshot instead (see Added).
- **`cluster-ctl` membership changes sent to a follower are refused.** A
  follower acknowledged them and then overwrote them with the leader's
  member list at the next heartbeat, so the change was lost while
  `cluster-ctl` reported success.

### Added

- **Raft snapshots: a cluster node that is far behind catches up.** A node
  that needs entries the leader has compacted -- one added to a running
  cluster, or one down for long -- could not catch up at all. The leader
  now sends it its database instead, a part at a time from one consistent
  snapshot, on a connection of its own; the node replaces its data range by
  range and continues with entries from there. It refuses queries and does
  not stand for election until the snapshot is installed, and discards an
  install that was interrupted, starting over as a new member. All nodes
  must be upgraded together: older ones do not understand the new message.
- **Each Raft node compacts its own log.** Compaction followed the slowest
  follower, so one node that was down kept every log growing, in memory and
  on disk. Now a node keeps the last 10 000 applied entries (or 64 MiB) and
  compacts once it holds twice that, so a compaction -- a rewrite of the log
  file -- is paid for by as many new entries; it used to happen every round.
  New settings: `ELYRASQL_RAFT_LOG_KEEP_ENTRIES`,
  `ELYRASQL_RAFT_LOG_KEEP_BYTES`, `ELYRASQL_RAFT_SNAPSHOT_CHUNK_BYTES`.
- Raft cluster tests that run real `elyrasql cluster` processes: start, kill,
  restart and add nodes (`crates/elyra-cli/tests/raft_cluster.rs`).
- A Raft chaos test (`crates/elyra-cli/tests/raft_chaos.rs`, run in CI's
  durability job): clients write all along while nodes are killed and
  restarted, a follower needs a snapshot, the leader dies and a node joins
  after compaction; every node must end with the same data, every
  acknowledged write in it, nothing no client wrote, and transfers between
  accounts must keep their total.

### Changed

- With `--binlog` and the default `ELYRASQL_SYNC=full`, the binlog is the
  write-ahead log. It is fsynced on every commit, and the data file is flushed
  in the background, so a commit costs one fsync as before. Binlog segments
  written from this version carry a checksum; older segments are still read.
- Raft cluster writes are 2-2.7x faster (3 nodes, 1-32 clients): the log
  file is no longer rewritten and fsynced every replication round, nor the
  election state on every `AppendEntries`.
- **All nodes of a Raft cluster must be upgraded together**: 1.12.18 nodes
  send messages (`InstallSnapshot`, `PreVote`) that earlier ones do not
  understand.

### Security

- `cookie` 0.18.3 (RUSTSEC-2026-0594). It is not built into ElyraSQL, but the
  audit covers the whole lock file.

### Upgrading

- No change to the database file. Binlog segments written from this version
  carry a checksum; older segments are still read.
- With `--binlog` and `ELYRASQL_SYNC=full`, the data file can trail the
  binlog by up to `ELYRASQL_SYNC_INTERVAL_MS` after a crash; the next start
  applies the missing records from the binlog. Keep the binlog directory on
  storage as reliable as the data file's.
- A replica now keeps its data file across restarts and resumes from it. One
  that cannot be continued exits with code 75 and bootstraps again on its
  next start, so run it under a supervisor that restarts it.
- Raft clusters: upgrade every node together. On first start a node applies
  the entries after its last compaction once more, as before; from then on it
  records how far it has applied.

## [1.12.17] - 2026-11-22

### Fixed

- **Concurrent autocommit updates of the same row no longer overwrite each
  other.** An autocommit `UPDATE`, `DELETE`, `REPLACE`, `INSERT IGNORE` or
  `INSERT ... ON DUPLICATE KEY UPDATE` read its rows outside any transaction
  and wrote them back unchecked, so two sessions running
  `UPDATE konto SET saldo = saldo + 1 WHERE id = 1` both read the old value
  and one increment was lost, with no error. Eight sessions adding 1 to a row
  200 times each left it at about 200 instead of 1600. Such a statement now
  runs as its own transaction; when another session changed its rows first,
  it re-runs on the new values, queued behind other re-runs on the same
  table, as MySQL's row lock would make it wait. Only a statement that loses
  64 times in a row reports 1213. Plain `INSERT` keeps its faster path.
  Because the statement's writes are now buffered until it commits, a single
  autocommit statement is bounded by `ELYRASQL_TXN_MAX_BYTES` (1 GiB by
  default), like a transaction.
- **A table scan inside a transaction no longer stops early after a write.**
  Scans read a table in batches and end at the first short one. A batch that
  came back short because the transaction had deleted rows from it ended the
  scan, so after `BEGIN; DELETE FROM t WHERE id = 1` on a 10 000-row table,
  `COUNT(*)` was 8191, `MAX(id)` was wrong and `UPDATE t SET ...` changed only
  4095 rows -- with no error. A row the transaction wrote past the batch also
  hid the committed rows before it: after a `DELETE` and an `INSERT` of a high
  key, `COUNT(*)` was 0. Autocommit statements were not affected.
- **Indexes over FLOAT/DOUBLE and BINARY/VARBINARY/BLOB columns hold their
  rows.** These values had no key encoding, so `CREATE INDEX` on such a column
  succeeded but left every row with a non-NULL value out of the index, without
  an error. A query the planner answered from it was wrong:
  `SELECT * FROM products ORDER BY price LIMIT 10` returned only the rows whose
  price is NULL, and `WHERE b = 'x'` on an indexed VARBINARY column failed with
  1235. A UNIQUE index on such a column accepted any number of duplicates.
  Floats now encode in numeric order, with `-0.0` equal to `0.0`, and binary
  strings in byte order, never case-folded, so these indexes and UNIQUE
  constraints work, and so does a DOUBLE or VARBINARY primary key. A value
  that still has no key encoding is now an error instead of a row silently
  left out.
- **Concurrent INSERTs get distinct AUTO_INCREMENT values and row ids.** Each
  statement read the stored counter and counted up from it on its own, so
  sessions inserting at once took the same values. Into an AUTO_INCREMENT
  table, 1747 of 2000 inserts from eight sessions failed with a false
  `Duplicate entry for key 'PRIMARY'`. Into a table without a primary key,
  whose hidden row id is the key, rows silently replaced each other: 250 of
  2000 were kept, with no error. Every value now comes from one counter per
  table shared by all sessions, and the stored counter can no longer be wound
  back by a slower commit. As in MySQL, a value taken by an INSERT that is
  rolled back is not handed out again.

### Upgrading

- On first start, the indexes over FLOAT/DOUBLE and binary columns that an
  earlier version left empty are filled in, before connections are accepted.
  A UNIQUE one may already hold duplicates it could not refuse: the first row
  keeps the index entry, and each duplicate is logged as an error naming the
  table, the index and the row. Remove the duplicates, then rebuild the index
  with `DROP INDEX` and `CREATE UNIQUE INDEX`.

## [1.12.16] - 2026-11-10

### Fixed

- **Arithmetic overflow is 1690, as in MySQL.** It was 1264, the code for a
  value too big for its *column*, so a client could not tell the two apart.
  `9223372036854775807 + 1`, `-9223372036854775808 DIV -1`,
  `ABS(-9223372036854775808)`, `ROUND(9223372036854775807, -1)`, and DOUBLE
  overflow (`1e308 * 10`, `EXP(1000)`, `POW(10, 400)`) are all 1690 now -- the
  DOUBLE cases used to return NULL, or `inf` from `POW`, and `ABS` returned the
  negative number. A value its column cannot hold is still 1264.
- **Unsigned arithmetic no longer wraps around.** `CAST(0 AS UNSIGNED) - 1`
  returned 18446744073709551615 and `18446744073709551615 + 1` returned 0; both
  are 1690, as in MySQL, and so is any result outside BIGINT UNSIGNED. A
  negative operand is fine when the result is not (`CAST(5 AS UNSIGNED) + -1`
  is 4), a remainder takes its dividend's sign (`CAST(7 AS UNSIGNED) % -3` is 1,
  not 7), and `18446744073709551615 DIV 1` is exact instead of capped at
  BIGINT's maximum.
- **A shift by 64 or more is 0.** `1 << 64` was 1 and `256 >> 64` was 256: the
  count was taken modulo 64.
- **`HAVING` without `GROUP BY` filters.** Unless the select list held an
  aggregate, it was ignored and every row came back: `SELECT id FROM t HAVING
  id > 2` returned all of `t`, and so did `SELECT 5 HAVING 0`. As in MySQL, it
  now filters the result rows (after `ORDER BY`, before `LIMIT`) and may name
  only select-list columns and aliases (1054 otherwise). An aggregate only in
  `HAVING` (`SELECT 1 FROM t HAVING COUNT(*) > 0`) makes the query one group,
  as it does in MySQL, instead of returning one row per row.
- **An uncorrelated subquery in `HAVING` works**, with or without `GROUP BY`
  (`HAVING COUNT(*) > (SELECT ...)`); it was refused with 1235.

## [1.12.15] - 2026-11-10

### Fixed

- **A Navicat or mysqldump dump restores.** Index definitions as MySQL writes
  them were refused with 1064, so every table with such an index failed to be
  created and its rows with it: `KEY k (a) USING BTREE` (how Navicat and `SHOW
  CREATE TABLE` write every index), `PRIMARY KEY USING BTREE (id)`, `ASC` /
  `DESC` key parts, `COMMENT`, `VISIBLE` / `INVISIBLE` and `KEY_BLOCK_SIZE`
  options, and `ALGORITHM` / `LOCK` on `CREATE INDEX` and `ALTER TABLE`. They
  are now accepted in `CREATE TABLE`, `CREATE INDEX` and `ALTER TABLE ... ADD`;
  a prefix length now works in `CREATE INDEX` too.
- **A foreign key shares an index that leads with its columns**, as in MySQL.
  It used to get an extra index of its own whenever no index had exactly its
  columns -- next to a `UNIQUE (order_id, pos)` for `order_id`, say -- which
  cost every write and showed up in `SHOW INDEX`.

## [1.12.14] - 2026-11-10

### Fixed

- **`SELECT 1 DIV 2 << 1` no longer ends the server.** sqlparser read the
  right side of `DIV` with the lowest precedence and unwrapped the result, so
  a rest it could not parse panicked -- and the server aborts on a panic.
  Any client that could run a query could stop it. It is now a syntax error,
  or the right answer where MySQL has one.
- **`DIV` binds like `*` and `/`, as in MySQL.** `7 DIV 2 + 1` was `7 DIV 3`
  (2, not 4), `a DIV b = 3` was `a DIV (b = 3)`, and `7 DIV 2 * 2` was 1, not
  6: wrong answers with no error wherever `DIV` met another operator.
- **The `MOD` operator and logical `XOR` work.** `7 MOD 4` was a syntax error
  and `a XOR b` refused with 1235; `XOR` binds between `AND` and `OR`, as in
  MySQL (sqlparser would have bound it above `=`).

- **BIGINT comparisons are exact above 2^53.** A filtered aggregate over a
  BIGINT column without an index compared the column as a double, which
  cannot tell neighbouring integers apart above 9007199254740992: `SELECT
  COUNT(*) ... WHERE cust = 9007199254740993` also counted the rows holding
  9007199254740992, and `>=`, `<>`, `IN` and `SUM` were off the same way. The
  zone maps that let a scan skip chunks rounded the same values, so a chunk
  could be skipped. An integer column is now compared as an integer, and its
  chunk bounds are rounded outward.
- **An integer compared with a DECIMAL compares exactly**, as in MySQL:
  `9007199254740993 = 9007199254740992.0` was true, and a BIGINT column
  matched the neighbouring value of a DECIMAL column.
- **An integer column compared with a constant takes MySQL's integer
  comparison** when the constant converts without loss: `cust =
  '9007199254740992'`, `cust = 9007199254740992e0`, `cust IN ('...')` and
  `BETWEEN` with string bounds matched the neighbouring integers too. Other
  strings (`' 5'`, `'5x'`, `'5.5'`), and a column against another column,
  still compare as doubles, as in MySQL.
- **`ALTER TABLE` checks the existing rows.** `MODIFY n INT NOT NULL` over
  NULLs, `MODIFY v TINYINT` over 300, `MODIFY e ENUM(...)` over other values,
  `ADD UNIQUE KEY` / `CREATE UNIQUE INDEX` over duplicates and `ADD FOREIGN
  KEY` over orphan rows were all accepted: the rows that broke the new rule
  stayed, and only later writes were refused. In strict mode each is now
  refused with MySQL's error -- 1138, 1264, 1265, 1062, 1452 -- and the table
  is left as it was. A string shortened in its own type is 1265 and one
  converted from another type 1406; an invalid date or time is 1292; NULL in a
  new primary key is 1138 (was 1105).
- **`MODIFY` to an `ENUM` or `SET` enforces its members.** Values outside them
  were accepted afterwards, as if the column were still a string.
- **`ADD [CONSTRAINT name] CHECK (...)` works.** It was refused with 1235; it
  now checks the existing rows (3819) and is enforced from then on.
- **`INSERT INTO t () VALUES ()` writes a row of defaults**, as does `INSERT
  INTO t VALUES ()`; both were refused. Leaving out a NOT NULL column that has
  no default is MySQL's 1364 (was 1048).

## [1.12.13] - 2026-11-06

### Fixed

- **A join in parentheses works on the right of another join.** `a LEFT JOIN
  (b JOIN c ON c.y = b.y) ON b.a_id = a.id`, `a JOIN (b LEFT JOIN c ON ...)
  ON ...` and deeper nestings failed with 1054 ("unknown column: c.y"): the
  tables inside the parentheses were never brought into scope. They now
  answer as in MySQL, in `SELECT`, `b.*`, views, and multi-table `UPDATE` and
  `DELETE` whose targets are inside the parentheses. A table or alias named
  twice in one `FROM` is now MySQL's 1066 (was 1105).

- **A subquery works in a `JOIN ... ON` condition.** `JOIN b ON b.a_id = a.id
  AND b.y IN (SELECT y FROM c)`, `LEFT JOIN b ON ... AND b.y = (SELECT
  MAX(y) FROM b b2 WHERE b2.a_id = a.id)` and every other subquery in `ON`
  was refused with 1235, in `SELECT` and in multi-table `UPDATE` and `DELETE`.
  One that does not depend on the joined rows now runs once; one that does
  runs for each joined row pair, and an outer join still keeps the rows left
  without a match.

- **A join whose `ON` adds a condition to its key is fast again.** `JOIN b ON
  b.a_id = a.id AND b.deleted_at IS NULL` -- every soft-deleting ORM's join --
  or `... AND b.status = 1` compared every pair of rows instead of hashing on
  the key: 98 s for two 20,000-row tables that the bare `ON b.a_id = a.id`
  joined in 0.07 s. The key now hashes and the rest is checked on each
  candidate pair, in inner, left and right joins alike.

- **`DROP TABLE` and `RENAME TABLE` take a table's triggers with them.** A
  dropped table's triggers stayed behind and fired on the next table created
  under the same name -- or broke its statements, when they named columns it
  did not have -- and a renamed table's triggers stayed under the old name, so
  they stopped firing on the table and fired on its successor instead. Both
  now follow MySQL, as does `ALTER TABLE ... RENAME`. Triggers left behind by
  an earlier version are removed when a table is next created under their
  table's name.
- **A subquery works in the `SET` of an `UPDATE`.** `UPDATE t SET total =
  (SELECT SUM(...) FROM items WHERE items.order_id = t.id)` and every other
  subquery in an assigned value -- correlated or not, single- or multi-table
  -- was refused with 1235.
- **A scalar subquery that returns more than one row is an error (1242).** It
  used the first row instead, so `SELECT`s returned, and `UPDATE`s and
  `DELETE`s changed, rows MySQL refuses to choose.
- **A write that reads its own table in a subquery is refused, as in MySQL.**
  `UPDATE t ... WHERE id IN (SELECT id FROM t)`, `DELETE FROM t WHERE x >
  (SELECT AVG(x) FROM t)`, `INSERT INTO t VALUES ((SELECT MAX(x) FROM t))`
  and the multi-table forms ran against ElyraSQL and failed against MySQL;
  they now fail with 1093 (1443 through a view over the table). Reading it
  through a derived table or CTE, and `INSERT ... SELECT`, still work.
- **A multi-table `UPDATE` enforces constraints.** `UPDATE a JOIN b ... SET`
  (and the comma form `UPDATE a, b SET ...`) wrote values that broke a unique
  key, child rows whose parent did not exist, values that failed a `CHECK`,
  and NULL into NOT NULL columns, and it skipped `ON UPDATE CASCADE`, stored
  generated columns and `BEFORE`/`AFTER UPDATE` triggers. It now validates
  each table it changes exactly as a single-table `UPDATE` does, and fails
  with MySQL's error (1062, 1452, 1451, 3819, 1048) without writing anything.
  If you ran multi-table updates against unique keys, check those keys for
  duplicates.
- **`UPDATE IGNORE` works.** It failed with 1146 "no such table: IGNORE": the
  parser read the keyword as the table name (`UPDATE LOW_PRIORITY` likewise).
  It now behaves as in MySQL, row by row: a row that would duplicate a key,
  break a foreign key or fail a `CHECK` is left unchanged while the others are
  updated, and a value its column cannot hold is stored as the nearest one it
  can -- the implicit default for NULL in a NOT NULL column, the bound for an
  integer out of range, a truncated string, `''` for an unknown `ENUM` value.
  `INSERT IGNORE` now does the same for those values, `CHECK` failures and
  rows without a parent, which it used to reject.
- **`UPDATE` checks keys row by row, in order, as MySQL does.** `UPDATE t SET
  id = id + 1 ORDER BY id DESC` was refused with 1062 because the new keys
  were compared with the stored ones as a set; it now succeeds, while `SET id
  = id + 1` without the `ORDER BY` still fails, as in MySQL.
- **Constraint errors carry MySQL's codes.** A NULL in a NOT NULL column is
  1048 (was 1105), a failed `CHECK` is 3819 naming the constraint (was 1105),
  an `ENUM` or `SET` value outside its members is 1265 (was 1105), and
  deleting or updating a parent row that is still referenced is 1451 (was
  1452). The 1451 and 1452 texts now follow MySQL's. `information_schema`
  no longer lists the internal `ENUM`/`SET` checks as `CHECK` constraints.

## [1.12.12] - 2026-11-05

### Fixed

- **`COLLATE` and the `BINARY` operator work in expressions.** `WHERE s
  COLLATE utf8mb4_bin = 'x'`, `ORDER BY s COLLATE ...`, and `BINARY s`, the
  usual way to compare a column exactly, were refused with 1235 (`BINARY w.s`
  and `BINARY UPPER(s)` with 1064). They now compare as MySQL does in `WHERE`,
  `ORDER BY`, `GROUP BY`, `DISTINCT`, `LIKE`, `IN`, `BETWEEN` and `MIN`/`MAX`;
  an unknown collation is 1273, another character set's 1253, and two
  different explicit collations in one comparison 1267.

- **A binary string compares with text as bytes.** `CAST(s AS BINARY) =
  'cafe'` and `CONVERT(s, BINARY) = 'cafe'` matched nothing, and a
  `VARBINARY` column compared with a string literal fell through to a numeric
  comparison.

- **`LIKE`, `IN` and `COUNT(DISTINCT)` follow a `utf8mb4_bin` column's
  collation.** All three compared case-insensitively whatever the column, so
  `s LIKE 'caf%'` matched `CAFE`, `s NOT IN ('cafe')` returned nothing, and
  `COUNT(DISTINCT s)` counted `cafe` and `CAFE` once. `MIN`/`MAX` and
  `GROUP_CONCAT(DISTINCT ...)` follow it too. And `LIKE` on the default
  collation now folds accents, as MySQL does: `'café' LIKE 'cafe'` was false.

- **`MIN`/`MAX` of a text expression no longer ends the connection.**
  `MAX(UPPER(s))` and `MIN(CONCAT(a, b))` were declared `DOUBLE`, and the
  first string result closed the connection.

## [1.12.11] - 2026-11-05

### Fixed

- **A cluster commits as soon as a majority has a write.** The leader waited
  for every follower to answer each replication round, so a follower it
  could not reach -- a network partition, a host that was down without
  refusing connections -- added its 500 ms deadline to every write, though
  the leader and the other follower were a majority within a millisecond. In a
  three-node cluster with one node unreachable, a write took 513 ms and now
  takes 24 ms; with all three up, 64 ms and now 47 ms, as the slowest follower
  no longer sets the pace. A follower still answering is sent the next
  entries once it has; acknowledged writes are on a majority as before.

- **`LOCK TABLES` locks what MySQL locks.** Another session waited only for a
  single-table write. A `SELECT` of a `WRITE`-locked table read it, and a
  joined `UPDATE` or `DELETE`, the `SELECT` of an `INSERT ... SELECT`, a view
  over the table and `CREATE TRIGGER` went straight through a `READ` or
  `WRITE` lock and `FLUSH TABLES WITH READ LOCK`. They now wait, as in MySQL.
  A second `LOCK TABLES` kept the first one's locks, so `READ` could not
  become `WRITE` and a table no longer named stayed locked; it now replaces
  them. The session holding the locks could write a table it locked `READ`
  and use tables it had not locked; that is now MySQL's 1099 and 1100, and a
  write under its own `FLUSH TABLES WITH READ LOCK` is 1223. Locking a view
  locks the tables it reads, a table named twice is 1066, and a missing one
  is 1146 with no lock left held. `UPDATE t JOIN t2 ... SET t.c = <value>`
  without a `WHERE` now needs `SELECT` on `t2`, which decides the rows it
  writes, as in MySQL.

## [1.12.10] - 2026-11-05

### Fixed

- **`INSERT IGNORE` and `REPLACE` honour unique keys.** Both checked only the
  primary key. `INSERT IGNORE` wrote a row whose unique key was already taken,
  and `REPLACE` wrote it beside the row it should have replaced, so a `UNIQUE`
  column could end up holding the same value twice -- including within one
  statement, from `INSERT IGNORE ... SELECT`, and in a table without a primary
  key. A plain `INSERT` was refused with 1062, as it should be. `INSERT IGNORE`
  now skips such a row, and `REPLACE` deletes every row the new one collides
  with, counting each as MySQL does. `REPLACE` also applies the foreign keys
  that reference the rows it deletes, as `DELETE` does: `RESTRICT` refuses it
  and `CASCADE` deletes the children, which it never did, not even for a
  primary-key collision. A table written this way before may hold duplicates;
  `SELECT col, COUNT(*) FROM t GROUP BY col HAVING COUNT(*) > 1` finds them.

- **`DROP ROLE` takes away what the role granted.** It removed the role but
  left its table and column grants and its members' memberships, so every user
  the role had been granted to kept reading and writing what it allowed, while
  `SHOW GRANTS` showed only `USAGE`; a role created later under the same name
  gave it all back. `DROP USER` of a role left the memberships too. Both now
  remove every grant and membership of the account, as in MySQL. A role dropped
  by an earlier version no longer grants anything, and creating an account
  under its name clears what it left.

## [1.12.9] - 2026-10-26

### Fixed

- **mysqldump can dump an ElyraSQL database.** It stopped at its first
  statement, `SET SESSION information_schema_stats_expiry=0`. Past that, it
  needed what ElyraSQL did not answer: `SHOW CREATE TABLE` of a view, `SHOW
  TRIGGERS`, `SHOW CREATE TRIGGER`, `SHOW CREATE PROCEDURE`,
  `information_schema.FILES`, `COLUMN_STATISTICS.SCHEMA_NAME`, `SET
  SQL_QUOTE_SHOW_CREATE`, the data query `SELECT /*!40001 SQL_NO_CACHE */ *`,
  and for `--lock-all-tables` `FLUSH TABLES [WITH READ LOCK]`. And `SHOW
  PROCEDURE STATUS` was always empty, so a dump would have left every procedure
  out. Each is now answered as MySQL 8.4 answers it, and a dump restores into
  ElyraSQL or MySQL with its tables, rows, views, triggers, procedures,
  partitioning and statistics; restored into ElyraSQL, it dumps again to the
  same file. A procedure now records how it was written, so `SHOW CREATE
  PROCEDURE` gives its parameter types back; one created before this is given
  back without them. `--all-databases` still gives an empty dump: mysqldump
  waits for a database named `mysql`, which ElyraSQL does not have.

- **`BLOB` values in a dump restore.** mysqldump writes them as `_binary
  '...'` with the bytes as they are. The introducer was refused, and a query
  whose text was not UTF-8 ended the connection. The literal is now read as the
  bytes it holds; bytes that are not UTF-8 anywhere else are MySQL's 1300, and
  the connection stays. `HEX()` and `LENGTH()` of a binary value read its bytes,
  not its text form (`HEX(X'DEADBEEF')` was `DEADEFBFBDEFBFBD`).

- **A partition bound written as MySQL writes it is kept.** `PARTITION p0
  VALUES LESS THAN (10) ENGINE = InnoDB`, as in every MySQL dump, lost its
  bound and became `MAXVALUE`, so `TRUNCATE PARTITION p0` emptied the whole
  table; a lowercase `partition` was not seen at all. `SHOW CREATE TABLE` now
  writes the partitioning, and `information_schema.PARTITIONS` has MySQL's
  columns.

- **A procedure parameter whose type has a comma works.** `IN amount
  DECIMAL(10,2)` split the parameter list at its comma, so the parameters after
  it were lost and the procedure failed when called.

- **Names with a backtick or a space are written so they can be read back.**
  `SHOW CREATE TABLE` did not double a backtick in a name, and `ALTER TABLE
  ... DISABLE KEYS`, which mysqldump writes around every table's rows, did not
  take a quoted name with a space.

- **`CREATE DATABASE IF NOT EXISTS` with options is accepted**, as `mysqldump
  --databases` writes it (`DEFAULT CHARACTER SET ... COLLATE ...`); for the
  database that is there, the options change nothing, as in MySQL. `FLUSH
  PRIVILEGES` is accepted as well: grants take effect when they are made.

- **A view's columns are described.** `information_schema.COLUMNS` left them
  out and `SHOW COLUMNS FROM <view>` / `DESCRIBE <view>` failed with 1146, so a
  tool that lists a view's columns -- an ORM's introspection, a GUI's schema
  tree -- found none. They are now described as in MySQL, without reading a
  row: a table's column as it is declared (NULL on the padded side of an outer
  join), a computed column typed as MySQL types it (`amt * 2` is
  `decimal(11,2)`, `SUM(amt)` is `decimal(32,2)`, `CONCAT(name, code)` is
  `varchar(23)`), and a `UNION` column as the wider of its arms. A view whose
  table was dropped is left out of `information_schema.COLUMNS`, and `SHOW
  COLUMNS` of it is 1356, as in MySQL.

- **Views are listed in `information_schema.TABLES` and `SHOW TABLE STATUS`.**
  Both left views out, though `SHOW FULL TABLES` listed them, so a tool that
  read the catalog to find a view, or counted what a schema holds, found
  nothing. A view is now listed as in MySQL: `TABLE_TYPE` `VIEW`, the comment
  `VIEW`, and NULL in the columns only stored tables have.

## [1.12.8] - 2026-10-25

### Fixed

- **`ORDER BY` a joined table's column that is not selected sorts by that
  column.** In a join, `SELECT x.name, y.id ... ORDER BY x.id, y.id` sorted by
  `y.id` twice: `x.id` was looked up by its bare name, `id`, and found the
  selected `y.id`. The rows were right and their order was not -- a row
  padded with NULLs by a `LEFT JOIN` came first, `ORDER BY x.id DESC, y.id`
  reversed the second key, and a `LIMIT` kept the wrong rows. It happened
  whenever the sort column was not selected and a selected column of another
  table had the same name, with and without `GROUP BY`. `ORDER BY MAX(x.id)`
  over a grouped join, which failed, now sorts too.

## [1.12.7] - 2026-10-25

### Fixed

- **mysqldump's session statements run.** `SET a = ..., b = ...` ran only its
  first assignment and dropped the rest without an error, so mysqldump's `SET
  @OLD_SQL_MODE=@@SQL_MODE, SQL_MODE='NO_AUTO_VALUE_ON_ZERO'` never set the mode,
  and a row with id 0 in an `AUTO_INCREMENT` column was renumbered on restore.
  Every assignment now runs, left to right, each right-hand side reading the
  variables as they were before the statement, as in MySQL.
  `character_set_client`, `character_set_results`, `character_set_connection`
  and `collation_connection` are accepted as `SET NAMES` is (the server speaks
  utf8mb4), as are `sql_notes` and `unique_checks`; a bare word assigned to a
  system variable is its value (`SET character_set_client = utf8mb4`); and
  `ALTER TABLE t DISABLE KEYS` / `ENABLE KEYS` is a no-op, as for InnoDB.
  `DROP FUNCTION IF EXISTS`, written before every function, has nothing to do
  (stored functions are not supported, so none exists), and `DROP PROCEDURE`
  of a missing procedure, which succeeded silently, fails with MySQL's 1305
  unless `IF EXISTS`, as `CALL` of one now does too (it was 1105).

- **A join in parentheses is read: `FROM (a JOIN b ON ...)`.** MySQL stores
  every view with a join in this form and mysqldump writes it back, so a
  restored view with a join was refused ("unknown column"), and so was any
  query written that way. The parentheses are taken out where that keeps the
  result: on the left of a join list or alone in `FROM` (after a comma too), for
  every join type, and on the right of an inner join when they hold only inner
  joins. An outer join inside a parenthesised right operand is still refused.

- **MySQL's version comments run.** The body of `/*! ... */`, and of
  `/*!NNNNN ... */` up to this server's 8.0.12 (`80012`), is code, as in MySQL;
  a later version's stays a comment. mysqldump writes every view, every trigger
  header and most of its session settings this way, and they were skipped as
  comments: a restored dump had no views and no triggers, and no error said so.

- **`CREATE VIEW` takes MySQL's `ALGORITHM`, `DEFINER` and `SQL SECURITY`
  clauses, and honours them.** `mysqldump` writes all three on every view, and
  each such statement was refused with a syntax error; so was `CREATE
  DEFINER=... PROCEDURE` or `TRIGGER`. A view now records its definer (the
  clause, or its creator) and runs as it: when the definer is a stored account,
  its privileges on the tables are checked, as in MySQL. `SQL SECURITY INVOKER`
  checks the querying user's instead. A refusal is MySQL's 1356 and names the
  view, not the tables behind it. `CURRENT_USER()` inside a view and
  `information_schema.VIEWS` report the definer and security type. Views created
  earlier run as `root@%`, as they always have.

- **`IF [NOT] EXISTS` on user and role DDL is honoured, and the errors are
  MySQL's.** `DROP USER IF EXISTS` of a missing account and `CREATE USER IF NOT
  EXISTS` of an existing one failed like the plain forms. `CREATE ROLE` of an
  existing account overwrote it: run against a user, it replaced their password
  and made them a role nobody could log in as. `DROP ROLE` of a missing name
  succeeded. Now, as in MySQL 8.4, the `IF` forms skip those names, the plain
  forms fail with 1396 (`Operation CREATE USER failed for 'carol'@'%'`; it was
  1105), and a statement naming several accounts is all or nothing.

- **A `BEFORE` trigger applies every assignment of a `SET`.** `SET NEW.a = x,
  NEW.b = y` applied only the first assignment and dropped the rest without an
  error, so the row was written with the other columns unset. The assignments
  now run in order, each seeing the ones before it (`NEW.b = NEW.a + 1` sees the
  new `a`), and `:=` is accepted, as in MySQL. A `;` or `,` inside a string
  literal in the body is text: it used to split the body there, and every
  `INSERT` or `UPDATE` that fired the trigger failed with a syntax error.

- **`USER()`, `CURRENT_USER()` and `CONNECTION_ID()` answer for the connection
  that asks.** They answered `root@%` and `1` for everyone. A view that showed
  each user their own rows (`WHERE owner = SUBSTRING_INDEX(USER(), '@', 1)`)
  therefore showed nobody anything, a column with `DEFAULT (CURRENT_USER())`
  or an audit trigger recorded root for every change, and a `DELETE ... WHERE
  owner = USER()` matched root's rows. Now, as in MySQL 8.4:
  - `USER()`, `SESSION_USER()` and `SYSTEM_USER()` are `user@client-address`;
  - `CURRENT_USER()` is the account, `user@%`, and the definer's (`root@%`)
    inside a view, procedure or trigger;
  - `CONNECTION_ID()` is the id `SHOW PROCESSLIST` lists.

  They are resolved in every clause, subquery, CTE and statement — `SET @v =`,
  `DELETE`, `CALL` arguments, procedure conditions, column defaults and
  `BEFORE` triggers included — and checked position by position against MySQL
  8.4. `CURRENT_USER` without parentheses, which was read as a column name and
  refused, works too.

## [1.12.6] - 2026-10-21

### Fixed

- **The server stops on SIGTERM.** Only SIGINT (Ctrl-C) was handled. SIGTERM
  is what `docker stop`, systemd and Kubernetes send, and a process running as
  PID 1 in a container ignores a signal it has no handler for: `docker stop`
  waited out its timeout (10 s by default) and then killed the server, which
  exited with 137. Outside a container SIGTERM ended it at once, as a crash.
  `serve`, `cluster` and `replica` now stop on either signal, and flush first,
  so with `ELYRASQL_SYNC=normal` every acknowledged commit is on disk before
  the process exits. Nothing was lost by the kill itself — every commit had
  reached the operating system — but a host shut down right after could lose
  the last unflushed ones.

## [1.12.5] - 2026-10-21

### Fixed

- **A cluster leader no longer loses its lease to one unreachable peer.** A
  replication round and an election asked the peers one after another, each
  allowed 500 ms, and reconnecting to a follower had no deadline at all. Two
  peers that did not answer kept a round past the 900 ms leader lease, so a
  healthy majority still saw its leader step down; a follower whose host
  accepted the connection and then stalled held the leader in the round
  indefinitely, and writes with it. Every peer is now asked at once, and each
  exchange — connecting, authenticating, the request and its reply — has one
  500 ms deadline.

- **A cached aggregate is no longer served stale after a restart.** With the
  column cache on (`ELYRASQL_COLUMN_CACHE_MB`), zone maps on, or for the row
  estimate the planner uses, the engine caches per table and serves an entry
  while the storage write sequence still equals the one it was built at. That
  sequence restarted at 1 in every process instead of continuing from the value
  in the data file, so after a restart it climbed back through values the file
  had already had: an aggregate read soon after the restart came back,
  unchanged, once as many writes had gone by — `COUNT(*)` gave 3 for a table
  with 4 rows. The sequence now resumes from the file, and is kept per
  database, and the caches are keyed by database as well as table.

- **A group commit applies its writes in the order they were made.** The
  storage writer folds consecutive writes into one transaction, and applied
  every job's deletes before any job's puts. A row inserted by one job and
  deleted by a later one in the same group therefore survived. Under load on a
  single server two sessions could hit this; on a cluster follower catching up
  it is the normal case — the follower applies a batch of log entries
  concurrently, so `INSERT` followed by `DELETE` of the same row diverged from
  the leader. Each job's deletes and puts are now applied in turn, inside the
  one transaction, and a duplicate key still fails only its own job.

### Security

- **rustls 0.23.46, rustls-webpki 0.103.16, webpki-roots 1.0.10**, for
  RUSTSEC-2026-0346, -0347, -0348, -0349, -0381 and -0382. ElyraSQL uses rustls
  for TLS on the MySQL port and on the cluster and replication links, and
  verifies peer certificates with rustls-webpki.

## [1.12.4] - 2026-10-09

### Fixed

- **The page cache no longer grows without bound under a write workload**
  (redb 2.6.3 → 2.6.4). `remove()` left the key's entry in the LRU queue behind
  and a later `insert()` of the same key pushed another, while the only trim ran
  inside `remove()` behind a size test the queue could stay under. A server whose
  page cache never reaches its configured limit therefore grew for as long as it
  ran — which is every long-lived deployment with a steady write load. Entries
  now carry a sequence number, so a stale queue entry is recognisable and an
  insert over a live key replaces it in place.

- **A subquery inside a `CASE` arm or a function argument is seen as a
  subquery.** `SELECT (SELECT 1) + 1` answered 2 while `SELECT ABS((SELECT -1))`,
  `SELECT COALESCE((SELECT NULL), 7)`,
  `SELECT CASE WHEN 1 IN (SELECT 1) THEN 1 ELSE 0 END` and the same with
  `EXISTS` were all refused — plain MySQL, every one of them. Three walkers
  over the same expression tree disagreed about where a subquery can appear:
  the router that picks which engine answers a `FROM`-less `SELECT` and the
  pass that resolves subqueries both stopped at `BinaryOp` and never descended
  into a `CASE` arm or a function's arguments, while `map_expr` — which had
  already grown those arms for the same reason — did. The router now asks the
  complete walker, which is now the only one; the resolver descends as far.
  This also makes an **uncorrelated** subquery work inside an aggregate:
  `SUM(CASE WHEN t.col IN (SELECT k FROM s) THEN 1 ELSE 0 END)` returns a
  number where it used to be refused.

- **A correlated subquery in an aggregate expression is refused when the
  statement is planned, not when a row arrives.** It was the catch-all of the
  per-row expression evaluator, so whether the statement was accepted depended
  on whether a row ever reached the expression: the same query was accepted on
  an empty table and refused on the first matching row. A limitation that only
  appears once there is data cannot be caught by a test fixture, an empty
  development database or a CI run — it is discovered in production, on the
  largest table. The single-table aggregate path now refuses it up front, as
  the join path already did, and names the aggregate it found it in.

- **The row evaluator no longer blames `WHERE` for an expression that is not in
  it.** It answers projection items, `CASE` arms, aggregate arguments and
  `ORDER BY` keys, and said "expression not supported in WHERE" for all of
  them — pointing at the one clause the expression was not in. A subquery now
  says what it is; anything else names no clause.

## [1.12.3] - 2026-10-04

### Fixed

- **`\_` and `\%` in a `LIKE` pattern match literally, as in MySQL.** The
  backslash was dropped when the string literal was read, leaving a wildcard:
  `'axb' LIKE 'a\_b'` and `'500' LIKE '50\%'` were true. A search that escapes
  its input that way -- Laravel's `addcslashes($term, '%_')`, for one --
  matched rows it should not have. Literals now keep the backslash before `_`
  and `%` (`LENGTH('\_')` is 2, as in MySQL), and `LIKE` treats the backslash
  as its escape character unless `ESCAPE` names another. Text in a user
  variable also keeps its backslashes when substituted back into a statement
  (`SET @v = 'a\\b'` read back as `a` and a backspace). Checked against MySQL
  8.4 on 17 cases, including stored views and both prepared-statement paths.

- **DDL commits the open transaction first, as in MySQL.** `CREATE`, `ALTER`,
  `DROP`, `RENAME`, `TRUNCATE` (of tables, indexes, views, triggers,
  procedures), account statements, `LOCK TABLES`, `ANALYZE TABLE` and a new
  `BEGIN` ran *inside* an open transaction, so a `ROLLBACK` after
  `INSERT ...; CREATE TABLE ...` undid the `INSERT` as well -- which MySQL
  had already committed. Worse, a second `BEGIN` in an open transaction
  silently discarded its writes, where MySQL commits them. These statements
  now commit the open transaction before they run, even when they then
  fail; temporary tables do not, as in MySQL. `REFRESH MATERIALIZED VIEW`
  stays inside the transaction, and the refresh the engine runs on reading a
  stale view no longer risks committing the reader's transaction. Checked
  against MySQL 8.4 on 18 sequences. In a read-only transaction, DDL now
  commits it and runs, as in MySQL, instead of being refused. `ANALYZE TABLE`
  names the table with its database, as MySQL does.

- **`SHOW TABLES` applies its filter and lists views.** `LIKE` and `WHERE`
  were ignored, so `SHOW TABLES LIKE 'nope'` listed every table -- and a tool
  that checks for a table that way always found it. They now filter as in
  MySQL: `LIKE` case-sensitively, as table names are, with the pattern in the
  column header (`Tables_in_elyra (st%)`), and `WHERE` over the result's
  columns. Views are listed too, and `SHOW FULL TABLES` adds `Table_type`
  (`BASE TABLE` or `VIEW`).

## [1.12.2] - 2026-10-04

### Fixed

- **`CALL` returns the procedure's result sets.** A `SELECT` in a procedure
  body ran, but its rows were dropped: the client got only an OK. Every
  `SELECT` -- in loops, handlers and nested `CALL`s too -- now comes back as
  its own result set, followed by the `CALL`'s OK with the rows the last
  statement affected, as MySQL sends them, over the text and the binary
  protocol. The server now offers `CLIENT_MULTI_RESULTS`, which clients such
  as `mysql_async` and sqlx only use when offered; a client without it gets
  MySQL's 1312. Inside procedures, a local named in the select list keeps its
  name as the column's (`SELECT n` returned a column named after `n`'s
  value), and an alias that is also a local's name is left alone (`SELECT x
  AS x` was a syntax error).

## [1.12.1] - 2026-10-04

### Fixed

- **`SELECT ... INTO @var` assigns the variable.** The clause was ignored --
  the row came back as a result set and the variable stayed NULL -- or, once
  the variable held a value, the statement failed as a syntax error, since
  `@var` was replaced by its value before parsing (`INTO 5`). It now works as
  in MySQL 8.4: after the select list or at the end, into several variables,
  with no result set; no row leaves the variables unchanged, a second row is
  error 1172 (after the first is assigned), and a column-count mismatch 1222.
  In a stored procedure, `SELECT ... INTO` also assigns locals (`DECLARE n
  INT; SELECT COUNT(*) INTO n FROM t`, which failed the same way), and no row
  raises `NOT FOUND` for a handler. A `DECIMAL` or `BIGINT UNSIGNED` in a user
  variable now reads back as a number rather than text (`SET @x = 1.5` gave
  `'1.5'`).

- **Read-only transactions refuse writes.** `START TRANSACTION READ ONLY` was
  accepted but not enforced: an `INSERT`, `UPDATE` or `DELETE` in it ran, and
  only a later `ROLLBACK` undid it. Every write -- including `REPLACE`, an
  upsert, `SELECT ... FOR UPDATE`, DDL and temporary tables -- is now refused
  before it runs, with MySQL's error 1792 (SQLSTATE 25006). The forms around
  it that were refused or failed to parse now work as in MySQL:
  `START TRANSACTION READ WRITE`, `... WITH CONSISTENT SNAPSHOT`, `SET
  TRANSACTION READ ONLY | READ WRITE` for the next transaction, `SET SESSION
  TRANSACTION READ ONLY` and `@@transaction_read_only` for the session (which
  also covers autocommit statements), and the combined `ISOLATION LEVEL ...,
  READ ONLY` form. An unscoped `SET TRANSACTION` inside an open transaction is
  refused with 1568. Checked statement by statement against MySQL 8.4. A
  stale materialized view is read as last refreshed in a read-only
  transaction, since refreshing it would be a write.

- **`DROP DATABASE` tells the truth about a name that holds nothing.** Every
  table lives in one database, which a connection may select under any name
  (`USE probe_ro` is accepted, and the catalog reports that name, as Laravel
  expects). Such a name then looked like a database that could not be dropped:
  `DROP DATABASE probe_ro` answered "not supported". From any connection not
  using that name it is now MySQL's 1008 *Can't drop database 'probe_ro';
  database doesn't exist*, which is the case -- nothing is stored under it --
  and a no-op with `IF EXISTS`. Dropping the connection's own name or `elyra`,
  which would drop every table, is still refused, with a message that says so.
  The docs now describe the aliasing; `frameworks.md` said `DB_DATABASE` had to
  be `elyra`.

## [1.12.0] - 2026-09-28

### Security

- **Column grants hold in every statement that reads, not only a plain
  `SELECT`.** A user granted `SELECT(pub)` on a table could read its other
  columns with a set operation (`SELECT sec FROM t UNION SELECT 'x'`), or copy
  them out with `INSERT INTO mine SELECT sec FROM t`: the column check
  returned early for any statement that was not a single `SELECT`. Every table
  a statement reads -- set operations, subqueries, the source of an `INSERT
  ... SELECT`, the tables of an `UPDATE` or `DELETE`, and a restricted table
  an `UPDATE` or `ON DUPLICATE KEY UPDATE` would copy within -- is now checked;
  a column-restricted table is readable only through a plain single-table
  `SELECT` of granted columns. The SELECT-privilege check also covers those
  statements now; it used to apply only to a `SELECT ... FROM`.

- **Replicas enforce column grants made after they started, and follow the
  primary's DDL.** A replica applies its primary's writes straight to storage,
  below the SQL session, but the engine's schema caches were invalidated only
  by statements run through a session. So on a replica:
  - a column grant (`GRANT SELECT(public) ON t TO u`) created on the primary
    after the replica had looked for one was **not enforced**: `u` could read
    every column of `t` there until the replica was restarted;
  - after an `ALTER TABLE` on the primary, the replica kept serving the old
    definition (a new column was "unknown");
  - a trigger created on the primary was missing from the replica's cache, so
    a cluster follower promoted to leader could write without it.

  The storage layer now keeps a schema generation, bumped after every commit
  that touches a schema key (table definitions, views, accounts, grants, roles,
  triggers) on every path, and the table-definition, trigger, privilege and
  feature caches are checked against it. The "do any column grants /
  materialized views exist" flags are also per database now; they were shared
  by every database in the process. Verified end to end with a primary and a
  replica, and by tests that fail on the previous release.

### Fixed

- **An account configured with the `write` tier can write.** `--auth
  user:pass:write` (and `--user`) accounts have no stored record, and the
  per-privilege check looked for their grants, found none and fell back to
  read, so such an account could not `INSERT`, `UPDATE` or `DELETE` anything.
  A configured account is now governed by its configured tier, as documented;
  grants apply to stored accounts (`CREATE USER`), which are unchanged.

- **Integer aggregates are exact on every path.** The fast columnar paths --
  used for two or more aggregates, a `GROUP BY` on one numeric column, and the
  opt-in column cache -- carried every numeric column as a double, so past 2^53
  answers were wrong with no error: `SUM(a), COUNT(*)` over `2^53+1` and `1`
  gave `9007199254740992`, and `MAX(a)` a neighbouring integer. Worse, a table
  with a `BIGINT UNSIGNED` column had **every other column's values counted
  twice** on those paths (`SUM(a), COUNT(a)` gave `120, 6` for `60, 3`), because
  the row decoder did not recognise the unsigned value and its fallback pushed
  the row again. Integer columns now aggregate as integers throughout, the
  decoder understands unsigned values, and a value a path cannot keep exactly
  sends the query to the general aggregator instead of being rounded. The
  general aggregator also rounded `SUM`/`AVG` over `BIGINT UNSIGNED` and `BOOL`,
  now exact. Verified against MySQL 8.4 on every path, with new differential
  cases; no measurable speed change.

### Changed

- **Privileges work as in MySQL: new accounts start with none, and reads need
  a grant.** A new account (`CREATE USER`, `CREATE ROLE`) could read every
  table; it now starts with `USAGE` only, as in MySQL. Reads are checked per
  table: `SELECT` granted globally or on the table reads it, column grants read
  those columns, and a table grant reads its table even after a global `REVOKE
  SELECT` -- which used to refuse it, as it did a column grant. An `UPDATE` or
  `DELETE` with a `WHERE` needs `SELECT` on its table, as in MySQL. A matrix of
  eight accounts by seven statements gives MySQL 8.4's answers exactly. Accounts
  created before this keep the global `SELECT` they had by default (`REVOKE
  SELECT ON *.* FROM u` aligns one); accounts configured at startup keep their
  configured tier.

- **`AVG` over an integer column or expression is `DECIMAL`**, with four
  decimals, as in MySQL: `AVG(a)` over `(10, 21, 2^53+1, 1)` is
  `2251799813685256.2500`. It was declared `DOUBLE`, which discarded the exact
  quotient every path already computed. `MIN`/`MAX` of an integer expression
  (`MIN(a*3)`) is now `BIGINT` rather than `DECIMAL`, also as in MySQL.

- **A single aggregate uses the columnar path, and aggregation uses up to 8
  cores.** The columnar scalar path required two or more aggregates, on the
  assumption that the streaming path was as fast for one; measured, `SUM`,
  `MIN`, `COUNT` or `AVG` alone over 20M rows is 2.1x faster there (574 -> 271
  ms) and `COUNT(*)` 2.4x. Aggregation parallelism was capped at 4 workers on
  the assumption that the scan is memory-bandwidth bound; it is CPU-bound, and
  8 workers were 1.2-1.7x faster than 4 on a 16-core machine (beyond 8,
  `COUNT(*)` slowed again). The default is now the available cores, capped at
  8, so a 4-core machine is unchanged. `ELYRASQL_AGG_WORKERS` still overrides.

- **An aggregate over a primary-key range scans just that range, in
  parallel.** `SUM(...) ... WHERE id > n` on an integer primary key fetched the
  matching rows into memory first -- every one decoded and held -- then
  aggregated them on one core, so over half a table it was three times slower
  than aggregating all of it. It now runs the same parallel, decode-in-place
  scan as a full-table aggregate, over only the keys in range, re-applying the
  filter to every row. On 20M rows: `SUM ... WHERE id > 10M` 1761 -> 281 ms,
  `COUNT(*)` likewise 1731 -> 278 ms, a range `GROUP BY` 1972 -> 477 ms. A range
  spanning fewer than 10,000 keys keeps the direct fetch, so point and short
  range queries are unchanged.

- **A columnar `GROUP BY` over a primary-key range reads just that range.**
  The columnar grouped path scanned the whole table whatever the filter, so
  `... WHERE id = 777 GROUP BY g` over 20M rows took 200 ms and `WHERE id > 15M`
  as long as no filter at all; zone maps could not help, because they skip by
  the values of other columns. A range or equality on a single integer primary
  key now reads only those keys, split across the workers: `id = 777` 200 ->
  0.2 ms, `id > 15M` 210 -> 58 ms. The key's range is used even when another
  column in the filter has an index.

- **The column cache aggregates in tight loops, one pass per column.** With
  `ELYRASQL_COLUMN_CACHE_MB` set, every value went through a per-cell type
  dispatch, and each aggregate re-read its column, so `SUM(x), MIN(x), MAX(x)`
  took three passes. A column now goes to the aggregate in whole slices (NULLs
  gathered out in runs), aggregates over the same column share one pass, an
  integer sum is computed exactly in vectorisable halves rather than as a
  128-bit add per value, and a large float batch is summed in eight lanes. On
  20M cached rows: `SUM` 19 -> 11 ms, `SUM, MIN, MAX` 56 -> 11 ms. A float
  batch of 1024 or more values can now differ from a strictly left-to-right sum
  in the last digit, as results merged from parallel workers already could;
  smaller batches keep MySQL's order exactly.

- **`EXPLAIN` no longer claims zone maps that do not run.** Every columnar
  `GROUP BY` was reported as `Aggregate: columnar group, zone maps`, including
  with zone maps off. It now names `, primary-key range`, `, zone maps` or
  `, columnar cache` only when that is what will run.

- **Statements no longer re-read the schema.** A point `SELECT` read its
  table's view record twice to learn it was not a view; an `INSERT` or
  `UPDATE` read the table's declared column widths; and every `UPDATE` and
  `DELETE` listed *every* table definition in the database to find foreign
  keys pointing at its own, so it slowed down with the number of tables. These
  reads now go through one cache of committed schema reads, checked against
  the storage layer's schema generation (the same one that keeps replicas
  correct), and the referencing-table lookup is cached per table. A point
  `SELECT` reads only its row: 73 -> 45 µs of server CPU. With 200 tables, an
  `UPDATE` by key takes 1.08 ms of CPU instead of 1.63.

- **Privilege checks no longer read storage on every statement.** Every
  `SELECT ... FROM` looked up the user's global privileges and roles -- two
  storage reads, each a hop to a blocking thread, even for an admin -- and
  every write by a non-admin user its table grants as well. Those reads are
  now cached, tagged with a generation of the `sys::` keyspace that the
  storage layer bumps after every commit touching an account, grant or role,
  on every path (sessions, replicas, cluster followers). A `GRANT` or
  `REVOKE` therefore applies to the very next statement of every connection,
  as before; inside a transaction reads still go through the transaction. A
  point query now costs 73 µs of server CPU instead of 112, and 8 clients
  reach 40,400 queries/s instead of 31,600.

- **`LOAD DATA INFILE` is 2.4x faster.** It turned the file into `INSERT`
  statements as SQL text, 50,000 rows each, and handed that text back to the
  SQL parser -- which spent more time tokenising the file than the insert spent
  storing it. The batches are now built as statements directly and inserted
  through the same path (same coercion, defaults, triggers, privileges and
  errors; the statement built is checked equal to the one parsed from the old
  text). One batch exists at a time, where the whole file used to be held as
  SQL strings. 20M rows (three numeric columns): 76 -> 32 s. MySQL 8.4 takes
  26 s; what remains is the single storage writer's B-tree inserts.

- **Expressions are compiled once per scan, not interpreted per row.** A
  column reference used to be resolved by name against the schema on every row
  -- two passes plus a fresh `Vec` each time -- a literal re-parsed, and a
  comparison's collation re-derived. Aggregate arguments (`SUM(col*2+1)`),
  aggregate filters and the `WHERE` of a streaming `SELECT` now compile to a
  small form with column indexes and parsed literals, evaluated through the
  same operator code as before (nodes without a compiled form stay
  interpreted, so results and errors are unchanged). The interpreter's own
  column lookup is also a single allocation-free pass now, and a streaming scan
  moves projected values instead of cloning them. On 20M rows: `SUM(col*2+1)`
  1071 -> 697 ms, an `OR` filter 1103 -> 664 ms, a filtered `SELECT` 4.1 -> 3.0 s.

- **The page cache is sized to available memory.** ElyraSQL used redb's fixed
  1 GiB default, so a scan over any larger table found nothing cached and
  re-read every page from the file through a syscall -- a third of an
  aggregate's CPU time on a 2.6 GB table, with the file already in the OS cache.
  The default is now a quarter of the memory the process can use: physical
  memory, or the cgroup limit in a container when that is lower (floor 64 MiB).
  `ELYRASQL_PAGE_CACHE_MB` overrides it, and the size is logged at startup. The
  cache fills only as pages are read. On 20M rows, aggregates became 1.7-2.7x
  faster; a cache smaller than the scanned table gives almost nothing, because
  a sequential scan evicts its own pages.

## [1.11.4] - 2026-09-26

### Security

- **rustls 0.23.45 (RUSTSEC-2026-0285).** rustls's TLS 1.3 handshake accepted
  handshake messages sent at the wrong encryption level when they followed a
  key-changing message in the same record. The transcript is still
  authenticated, so a handshake cannot be altered or completed through it; the
  advisory rates it CVSS 5.3, low confidentiality impact only. ElyraSQL uses
  rustls wherever it speaks TLS -- the MySQL listener, replication and the
  cluster control plane (as both server and client), and outbound embedding
  calls through ureq -- so every release from 0.9.9 through 1.11.3 shipped an
  affected version (0.23.41). The advisory was published on
  2026-09-14, two days after 1.11.3, which is why that release's audit was
  green. rustls is now 0.23.45 and rustls-webpki 0.103.15, in both lockfiles; no
  code change.

## [1.11.3] - 2026-09-12

### Fixed

- **The expression-depth limit now follows the caller's stack (#116).** A deeply
  nested expression (`1+1+1...`, a huge `OR` chain, nested functions) is refused
  before parsing so it cannot overflow the stack, but the fixed limit (2000) was
  calibrated to a server worker's stack. On a smaller one -- an `elyra-embed`
  host thread, or a unit-test harness thread, both supported since 1.10.0 -- a
  statement well inside the limit could still overflow and abort the whole
  process (`panic = "abort"`), because the evaluator's frame is large (~18 KiB
  per level in debug). The **expression-nesting** ceiling is now the smaller of
  `ELYRASQL_MAX_EXPR_DEPTH` and what the calling thread's stack can actually hold,
  so a too-deep expression is refused with a clean *too deeply nested* error
  instead. The server's 16 MiB worker stacks keep the full ceiling; only a small
  caller sees a lower one. Set-operation (`UNION`/`INTERSECT`/`EXCEPT`) chains --
  executed iteratively, not recursed per branch -- stay bounded by the configured
  ceiling regardless of stack, so their behaviour is unchanged.

- **`SET @var` inside a stored procedure reaches the session (#120).** A user
  variable assigned in a procedure body landed in the procedure's local scope
  and was discarded when `CALL` returned, so `CREATE PROCEDURE p() BEGIN SET
  @total = 6; END; CALL p(); SELECT @total` answered *unknown column* instead of
  `6`. `@`-names now write to the session (as MySQL does, wherever they are
  assigned) while bare names stay procedure locals, and a body reads `@`-vars
  from the session too -- so an accumulator loop over `@total` works and a body
  sees a `@var` the caller set. A local and a session variable of the same name
  no longer collide. Verified against MySQL 8.4, with a new stored-procedure
  section in the differential harness (its statement forms were uncovered
  before).

- **`NOW()` is frozen per statement.** Each call read the clock fresh, so
  `SELECT NOW() = NOW()` was `0`, and `INSERT ... VALUES (NOW(), NOW())` stored
  two different timestamps -- an ORM setting `created_at` and `updated_at`
  together got mismatched values. The whole family (`NOW`, `CURRENT_TIMESTAMP`,
  `LOCALTIME`/`LOCALTIMESTAMP`, `CURDATE`, `CURTIME`, `UNIX_TIMESTAMP()` and the
  `UTC_*` forms) is now resolved to one instant, captured at the start of the
  statement, across every expression and subquery in it -- matching MySQL. Done
  in the statement pre-pass (as `LAST_INSERT_ID()` already is), so the value
  keeps its `DATETIME`/`DATE`/`TIME` type. `SYSDATE()` deliberately stays live,
  as MySQL leaves it. Verified against MySQL 8.4.

- **`||` honours `PIPES_AS_CONCAT` (#124).** It was rejected outright ("operator
  not supported"). It now follows MySQL: logical `OR` in the default mode, string
  concatenation (NULL-propagating, like `CONCAT`) when `PIPES_AS_CONCAT` is set --
  which sqlx sets on every connection, so the flag was visible in `@@sql_mode`
  while the operator did nothing. Resolved per statement from the session mode,
  so it toggles live and is per session. Every shape checked against MySQL 8.4,
  in both modes.

### Added

- **`UTC_TIMESTAMP()`, `UTC_DATE()`, `UTC_TIME()` and `CONVERT_TZ()` (#123).**
  The engine evaluates every temporal function in UTC (`@@system_time_zone` is
  `UTC`), so the UTC_* forms were the one temporal function whose value was
  already present under another name; they now exist. `CONVERT_TZ(dt, from, to)`
  shifts by the difference of two fixed offsets (`+HH:MM`, `-HH:MM`, `SYSTEM`,
  `UTC`), preserving fractional seconds and propagating NULL. A named zone
  (`Europe/Oslo`) returns NULL, needing time-zone tables this build does not
  carry -- as MySQL does with none loaded. Offset arithmetic checked against
  MySQL 8.4.

- **Session time-zone offsets are honoured (#125).** `SET time_zone` used to
  reject every non-UTC value, so a client that set `+02:00` was refused and
  `NOW()` was UTC-only. A numeric offset (`[+-]HH:MM`, within `±14:00`) is now
  accepted and applied: the local now-family (`NOW`, `CURRENT_TIMESTAMP`,
  `LOCALTIME`/`LOCALTIMESTAMP`, `CURDATE`, `CURTIME`) reads in the session zone,
  the `UTC_*` forms stay in UTC, and `FROM_UNIXTIME(n)`/`UNIX_TIMESTAMP(dt)`
  interpret their value in the session zone (via `CONVERT_TZ`), while
  `UNIX_TIMESTAMP()` with no argument stays an absolute instant. A named zone
  (`Europe/Oslo`) is still refused -- it needs a zone table with the DST rules a
  fixed offset cannot express. Converting stored `TIMESTAMP` columns on read is
  tracked separately. Every offset checked against MySQL 8.4.

### Added

- **`GROUPING()`.** A `WITH ROLLUP` subtotal row and a group whose key is
  genuinely NULL both show `NULL`, and nothing in the row told them apart -- a
  client had to guess from row position, which is fragile enough that one built
  on this server offered subtotals only for two grouping columns, where position
  is unambiguous. `GROUPING(col, ...)` now returns MySQL's bit mask (leftmost
  argument most significant) in the projection, `HAVING` and `ORDER BY`, so
  `IF(GROUPING(region), 'Total', region)` labels a pivot margin the way it does
  on MySQL. Every value is checked against MySQL 8.4; misuse reports MySQL's
  codes and wording (1111 without `ROLLUP`, "Argument #N ... is not in GROUP
  BY").

- **`EXPLAIN` names the aggregation path.** A grouped query answered `type=ALL`
  with an empty `Extra`, identical for the vectorised path and the one that
  spills to disk -- the server's defining feature was invisible to the client,
  and a user could not see when a rewrite had pushed a query off the fast path.
  `Extra` now says `Aggregate: columnar scalar`, `Aggregate: columnar group, zone
  maps`, `Aggregate: parallel streaming`, `Aggregate: partitioned, spilling`,
  `Rollup: N aggregation passes`, or `Aggregate: materialised over join`. The
  classifier calls the same plan checks execution does.

### Fixed

- **`ORDER BY COUNT(*)` works when `COUNT(*)` is aliased in the projection.**
  Output rows are sorted by output column, and the output column of `COUNT(*) AS
  c` is `c`, so resolving `ORDER BY COUNT(*)` *by name* failed with "unknown
  output column" -- while the unaliased and `ORDER BY c` spellings worked, which
  is why it hid. Generated SQL nearly always aliases, so three of four generated
  forms failed. The same for `region AS r ... ORDER BY region`. ORDER BY
  expressions that name a projection item are now resolved to its position,
  in both the grouped and the rollup path; a rollup `ORDER BY` may also name an
  aggregate that is not projected.

- **A rolled-away column is NULL inside expressions, not only as a bare item.**
  `CONCAT(region, '!')` on a subtotal row read the base column instead of NULL.
  The substitution is now recursive over the projection and `HAVING` (and
  deliberately not `WHERE`, which filters base rows before aggregation).

- **`docs/olap.md` said `ROLLUP` was not supported.** It has been for some time.

## [1.11.2] - 2026-09-07

**Rust applications can connect.** sqlx opens every connection with a statement
ElyraSQL refused -- a scalar subquery as a `SET` value, and `time_zone` as a
session variable -- so no sqlx application got as far as its first query. Both
are accepted now, and a duplicated `@@sql_mode` flag the same statement produced
is fixed alongside. Nothing else changes; no on-disk format change and no
upgrade steps. A 1.11.1 database opens in 1.11.2 unchanged.

### Fixed

- **sqlx (Rust) can connect.** sqlx-mysql runs one statement on every new
  connection, before the application's first query:

  ```sql
  SET sql_mode=(SELECT CONCAT(@@sql_mode, ',PIPES_AS_CONCAT,NO_ENGINE_SUBSTITUTION')),time_zone='+00:00'
  ```

  Both halves were refused with error 1235 -- a scalar subquery was not a valid
  `SET` value, and `time_zone` was not a recognised session variable -- so **no
  sqlx application could connect at all**, including anything generic over
  `AnyPool`, which cannot turn the statement off. `docs/frameworks.md` had said
  sqlx works out of the box; it did not, and now does.

  A `(SELECT ...)` in a `SET` value now runs as a query and must return exactly
  one row and one column, as in MySQL. `time_zone` is a session variable, echoed
  by `@@time_zone`/`@@session.time_zone` while `@@global.time_zone` stays
  `SYSTEM`, exactly as MySQL 8.4 reports it. Only spellings that mean UTC are
  accepted (`+00:00`, `SYSTEM`, `UTC`): ElyraSQL already evaluates every temporal
  function in UTC, so `+00:00` is honoured exactly -- which is what sqlx's
  `chrono`/`time` types assume. A non-zero offset is refused with a reason rather
  than stored and silently not honoured (#125). Two neighbouring gaps surfaced
  by the same measurement are tracked separately: `UTC_TIMESTAMP()` and
  `CONVERT_TZ()` are not implemented (#123), and `||` is not a concatenation
  operator even with `PIPES_AS_CONCAT` set (#124).

  Reported from Grove, where the convert tool could not reach ElyraSQL through
  sqlx's `Any` driver.

- **`@@sql_mode` is a set, not a list with duplicates.** `SET sql_mode =
  CONCAT(@@sql_mode, ',NO_ENGINE_SUBSTITUTION')` stored the flag twice when it
  was already present, returning a string MySQL never produces. Now
  deduplicated case-insensitively with the first spelling kept and empty items
  dropped. The client's order is preserved; MySQL's canonical ordering is a
  cosmetic difference this does not close.

## [1.11.1] - 2026-09-02

**A security release. Upgrade, and read the note if you store binary data.**

Two defects, both confirmed against a running server before being fixed. The
first corrupted data silently: binary parameters bound through prepared
statements lost every byte that was not valid UTF-8, with no error. The second
let one malformed stored procedure abort the whole server, for every client, on
every restart. Nothing else changes; a 1.11.0 database opens in 1.11.1 unchanged.

The fix for the first cannot repair rows already written. `docs/installation.md`
says how to find them.

### Fixed

- **Security: binary data bound through a prepared statement is stored exactly.**
  A parameter that was not valid UTF-8 -- an image, a hash, ciphertext, anything a
  driver sends as bytes over the binary protocol -- was rendered into SQL text
  through `from_utf8_lossy`, which replaced every invalid byte with U+FFFD and
  raised no error. Seven bytes went in, fifteen came back:

  ```
  sent: 00 80 ff fe 27 5c c3
  got:  00 ef bf bd ef bf bd ef bf bd 27 5c ef bf bd
  ```

  Every client using server-side prepared statements for BLOB columns was
  affected (PDO without emulated prepares, Go `database/sql`, JDBC with
  `useServerPrepStmts`, Python connectors with `prepared=True`), silently. Bytes
  that are not valid UTF-8 are now rendered as a hex literal, `x'..'`, which is
  what the engine already uses to spell `Value::Bytes` as SQL. Text parameters
  keep the quoted form, so comparison under a case-insensitive collation is
  unchanged. Data already written through the old path is corrupted on disk and
  must be re-inserted.

- **Security: a stored procedure with a nameless cursor no longer aborts the
  server.** `DECLARE  CURSOR FOR ...` (no cursor name) hit an `unwrap()` in the
  body parser. Under the release profile's `panic = "abort"` that is not a
  failed statement but the whole process, for every client. Worse, the body was
  parsed only at `CALL`, so an admin's typo was stored, survived restarts, and
  detonated for whoever called it -- a restart loop.

  The parser now returns an error, and a procedure body is parsed at `CREATE
  PROCEDURE`, so a body that cannot be parsed is refused with the statement in
  front of the person who wrote it. Two property tests now feed the body parser
  arbitrary and keyword-shaped input and require that it never panics, the same
  invariant the SQL preprocessors already carry.

### Internal

- **`cargo audit` is honest again.** It passed with four warnings nobody saw,
  because CI fails only on vulnerabilities. `mysql_async` (the test client) was
  on a yanked release and is bumped to 0.37.1; the three that remain -- one
  unsound advisory and two yanked crates, all transitive through that same
  dev-dependency and none in the shipped binary -- are now documented in
  `.cargo/audit.toml` with the same reasoning the rest of the allowlist carries.

## [1.11.0] - 2026-08-27

**Two ways to reach the database that did not exist before.** An embedding index
lets the database keep a vector column in step with a text column by itself, and
`elyrasql mcp` serves a schema and its data to an AI agent over stdio. Two fixes
under them, one of which lifts a limit MySQL never had.

No on-disk format change and no upgrade steps: a 1.9.x or 1.10.0 database opens
in 1.11.0 unchanged, and a 1.11.0 database still opens in either.

### Added

- **`elyrasql mcp`: serve a database to an AI agent.** A Model Context Protocol
  server over stdio, so an agent can introspect the schema and run SQL with no
  server, port or driver involved:

  ```bash
  elyrasql mcp --data app.edb
  ```

  Three tools -- `list_tables`, `describe_table`, `query` -- returning JSON
  rather than rendered tables, with `DECIMAL` kept as a string so its scale
  survives a model reading prices.

  **Read-only by default.** Writes are refused by the engine's privilege check
  rather than by looking for dangerous keywords in the SQL, which is the only way
  to refuse them reliably. `--allow-writes` grants `Write`, never `Admin`:
  `INSERT`/`UPDATE`/`DELETE` become possible while `DROP TABLE`, schema changes
  and `GRANT` stay refused. Results are truncated at 200 rows by default and
  always say when they were, since a model that cannot tell a partial answer from
  a complete one will reason from the partial one.

  Implemented without a new dependency, and tested by driving the real binary
  over real stdio.

- **Declarative embedding indexes.** `CREATE EMBEDDING INDEX ... ON t(text) INTO
  vec USING MODEL '...'` makes the database keep a vector column in step with a
  text column, so an application stops orchestrating re-embedding:

  ```sql
  CREATE EMBEDDING INDEX body_ix ON articles(body) INTO embedding
      USING MODEL 'text-embedding-3-small';
  INSERT INTO articles (body) VALUES ('data protection law');  -- that is all
  ```

  What needs embedding is derived from the data — a hash of the `(model, text)`
  pair against the hash recorded when the vector was written — rather than from a
  write hook, so bulk loads, restores, binlog replay and replication apply are
  covered too. Nothing in the `INSERT`/`UPDATE` path changed.

  Writing back runs in a serializable transaction, so an `UPDATE` landing while
  the provider is being called is never overwritten; the row stays pending and is
  picked up next sweep. Failures back off exponentially and dead-letter after
  five attempts, which `SHOW EMBEDDING INDEXES` reports as `Retrying`/`Failed`.
  Editing the text clears the state. Sweeps are driven by
  `--embedding-sweep-secs` (30 by default, `0` disables) and do nothing at all
  while no provider is configured.

  Verified end to end against a real provider (Ollama, `all-minilm`, 384
  dimensions) over the MySQL protocol: three semantic queries sharing **no words**
  with their target each ranked it first.


### Fixed

- **A flat `UNION` chain no longer fails at 65 branches (#112).** Set operations
  parse left-associatively, so `A UNION B UNION C` is `SetOp(SetOp(A, B), C)`.
  Execution recursed into that, costing one nesting level per branch until
  `MAX_QUERY_NESTING` refused the statement:

  ```
  ERROR 1105 (HY000): query error: query nesting exceeds 64 levels
  ```

  MySQL 8.4 runs a thousand branches without complaint, and generated SQL emits
  one branch per entity as a matter of course. This was found by a script that
  built one `SELECT COUNT(*)` per table: fine at 25 tables, refused at 90.

  A `UNION` chain now runs as a flat list. Uniform chains only -- the walk stops
  at any branch whose operator or quantifier differs, because
  `(A UNION B) UNION ALL C` is neither a three-way `ALL` nor a three-way
  `DISTINCT`, and `INTERSECT`/`EXCEPT` are not associative the way `UNION` is.
  Both keep the pairwise path and their existing results, checked against MySQL
  8.4 across fifteen shapes including mixed operators, mixed quantifiers,
  parenthesised sub-chains, `ORDER BY`/`LIMIT`/`OFFSET`, NULLs and collation.

  The branch queries are also built field by field rather than by cloning the
  statement, which previously copied the entire chain once per branch --
  quadratic in the branch count, and the first thing to overflow the stack,
  about three times sooner than parsing the same statement does.

  Set-operation keywords now count toward the pre-parse depth guard, since
  parsing and dropping the tree still recurse even though executing it no longer
  does. A chain past the limit is refused with a parse error rather than
  aborting the process; a server runs 2,000 branches, up from 64.

  That budget is shared with expression depth, so a statement that combines
  thousands of operators *and* thousands of set-operation branches can now be
  refused where only one of the two used to count. Both halves genuinely deepen
  the same tree, so counting them together is the honest accounting -- but it is
  the one shape this release accepts less of than 1.10.0 did.

- **A database file is released when its handle is dropped, not shortly after
  (#110).** The storage writer runs on a detached thread that holds the storage
  -- and so the file lock -- until it observes its job queue close, with nothing
  synchronising that back to whoever dropped the handle. A server opens its file
  once per process and never noticed; opening and closing the same file in a
  loop, which is what an embedded test suite does, hit it every time:

  ```
  storage error: Database already open. Cannot acquire lock.
  ```

  `Db::close_waiter()` returns a handle that waits for the release, and dropping
  an `elyra_embed::Database` now uses it. Reopening the same path immediately is
  deterministic rather than retried into working -- pinned by a test that runs
  the loop with the retry budget set to zero.

  A handle that cannot be released because a `Connection` outlived its
  `Database` is reported rather than waited on indefinitely.

- **A held file lock is its own error kind.** `Error::StorageLocked` carries the
  path and maps to MySQL 1015 (`ER_CANT_LOCK`), where before it was an opaque
  `Error::Storage` string. `elyra-embed` had to match on the storage engine's
  message text to recognise it, which is the pattern removed from the catalog
  errors in 1.9.6; it now matches on the variant.

- **`ai_embed()` now has a test that speaks HTTP.** The request construction,
  `Authorization` header and response parsing had no coverage at all — every test
  stopped at the function boundary. There is now an integration test with a real
  socket and a real HTTP exchange.


### Internal

- **One statement tokenizer, not two.** `users.rs` carried its own word/string/
  symbol tokenizer for `GRANT` and `CREATE USER`; embedding-index DDL needs the
  same one. It moved to `sqllex`, which already exists because seven copies of a
  SQL scanner were once six too many.

## [1.10.0] - 2026-08-26

**ElyraSQL now runs without a server.** The engine opens a database file
in-process, as a library, with a C ABI for languages that reach Rust through an
FFI. That is the whole release.

The minor bump is for the new surface, not for changed behaviour: nothing an
existing client reads is different, there is no on-disk format change, and there
is no upgrade note. A 1.9.x database opens in 1.10.0 unchanged, and a 1.10.0
database still opens in 1.9.x.

### Added

- **Embedded mode: the engine as an in-process library.** `elyra-embed` opens an
  `.edb` file directly — no server, no socket, no wire protocol — and
  `elyra-embed-capi` exposes the same API over a C ABI for hosts that reach Rust
  through an FFI.

  ```rust
  let db = Database::temporary()?;        // deleted when it drops
  let conn = db.connect();
  conn.execute("INSERT INTO users (name) VALUES ('Ada')")?;
  ```

  The SQL semantics are identical to the server's because it is the same engine:
  `elyra-engine` already depended on storage and nothing above it, so this adds a
  second entry point rather than a second implementation. Verified in both
  directions against the released 1.9.9 image — a file written in-process is
  served and queried over the MySQL protocol, and a row the server wrote reads
  back in-process, with the same values.

  The facade owns a Tokio runtime and blocks, so callers need none of their own.
  Calling it from inside an async context returns an error instead of the panic
  `block_on` would otherwise raise.

- **A database file can be reopened immediately after closing.** The storage
  writer runs on a detached thread that holds the storage handle — and so the
  file lock — until it observes its job queue close, with nothing synchronising
  that back to whoever dropped the handle. A server opens its file once per
  process and never sees this; opening and closing the same file in a loop, which
  is what an embedded test suite does, hit it constantly. `Database::open` now
  waits the window out (`Config::lock_wait`, 2s by default) while still failing
  on a genuinely concurrent open. The underlying handle lifecycle is unchanged
  and still cannot be awaited deterministically (#110).

## [1.9.9] - 2026-08-21

**A security release. Upgrade if you run replication.**

Three independent holes in the replication surface, all reachable in 1.9.8. The
first needs no credentials and no handshake: connecting to the replication port
returns a full copy of the database. If you run a primary with
`--replication-listen`, or a replica, treat this as urgent — and read the upgrade
note, because the fixes are deliberately breaking.

### Fixed

- **Security: `elyrasql replica` now requires accounts on its MySQL listener.**
  The replica subcommand had no auth flags at all and always started with open
  authentication (any username/password logged in as Admin), exposing the full
  replicated data set to anyone who could reach the port. It now accepts
  `--user`/`--password`/`--auth USER:PASS:ROLE` exactly like `serve`, and
  refuses to start credential-less unless `ELYRASQL_ALLOW_OPEN_AUTH=1`
  explicitly opts in.

- **Security: replication authentication is now mutual and mandatory.** A
  replica applies everything its primary sends, but it never verified the
  primary's identity: any host accepting TCP connections on the primary's
  address could impersonate it (no TLS by default) and feed the replica
  arbitrary data — fabricated tables, tampered rows, corrupted catalog state —
  which the replica then served to clients. The primary must now prove
  knowledge of `ELYRASQL_CLUSTER_SECRET` back to the replica before any data
  flows, and a replica refuses to start without a secret unless
  `ELYRASQL_ALLOW_OPEN_AUTH=1` explicitly opts in. Primary and replica must be
  upgraded together (the handshake changed).

- **Security: the replication endpoint now requires authentication on every bind
  address, loopback included.** The endpoint hands a full copy of the database
  to every connecting peer, so an unauthenticated listener let any local
  process (or SSRF payload) that could open a TCP connection exfiltrate all
  data. Startup is refused unless `ELYRASQL_CLUSTER_SECRET` is set or
  `ELYRASQL_ALLOW_OPEN_AUTH=1` explicitly opts in. Non-loopback binds were
  already refused; this closes the loopback gap.

## [1.9.8] - 2026-08-21

One contribution, and it changes numbers. Exact `DECIMAL` arithmetic closes the
largest remaining MySQL-compatibility gap: division, modulo, `ROUND`,
`TRUNCATE`, `MOD()`, `AVG` and `SUM` all evaluated in binary floating point where
MySQL evaluates them exactly.

**Results and result types both change**, so there is an upgrade note in the
installation docs. Nothing touches your data, and every change moves toward
MySQL rather than away from it.

### Fixed

- **Exact DECIMAL arithmetic, matching MySQL.** Division, modulo, `ROUND`,
  `TRUNCATE`, `MOD()`, `AVG` and `SUM` (aggregate and window) evaluated in binary
  floating point where MySQL evaluates them exactly. The values agreed only while
  they stayed small and round:

  ```sql
  SELECT ROUND(1.005, 2);   -- was 1.00, MySQL 1.01
  SELECT SUM(p) OVER ();    -- was 25.050000000000004, MySQL 25.05
  ```

  `ROUND(1.005, 2)` is the shape that matters: 1.005 has no exact binary form, so
  rounding it through `f64` rounds *down*. That is a money column.

  Results now follow MySQL's rules, all measured against 8.4 rather than taken
  from the manual: division gives the dividend's scale plus
  `div_precision_increment` (4), so `10 / 3` is `3.3333` and `7.00 / 2` is
  `3.500000`, rounding the last digit half away from zero; modulo keeps the wider
  scale; `ROUND`/`TRUNCATE` keep the narrower of the requested digits and the
  value's own scale, so `ROUND(1.5, 5)` stays `1.5`; `AVG` follows the division
  rule; and `SUM` widens to `DECIMAL` even over integers, because the total can
  exceed the column's range. `ABS` keeps its argument exact rather than
  detouring through `f64`.

- **A string bound on a numeric key no longer drops rows.** `k > '1.5'` on an
  `INT` primary key coerced the bound to 2 and kept the strict `>`, so row 2 was
  never returned. Bound coercion already compensated for rounding, but only when
  the literal was a `FLOAT` or `DECIMAL` — a string one was assumed
  value-preserving. Pre-existing, and reachable through any scalar subquery whose
  result is rendered as text.


## [1.9.7] - 2026-08-20

Nothing here changes an answer a client reads, and there is no upgrade note.
One change widens the MySQL differential harness; the other keeps the build green
against Rust 1.98's new lints, and touches real code to do it -- behaviour is
identical, but the SIMD distance kernels and the hex-literal decoder were
rewritten.

### Internal

- **The MySQL differential compares result column types and affected rows**, not
  just returned rows and error codes. Both gaps had let real divergences through
  to users, found by hand rather than by CI: booleans in arithmetic came back as
  `DOUBLE` where MySQL sends `BIGINT` (every value matched, so every case
  passed), and `INSERT ... ON DUPLICATE KEY UPDATE` reported 1 affected row where
  MySQL reports 2, in five shapes across two code paths, with nothing looking at
  the count at all. Both were fixed in 1.9.6; this is what stops the next one.

  Column types are compared under an equivalence relation rather than exactly.
  Integer widths and the string/blob family are folded together — no client can
  observe those — while `DOUBLE` is deliberately kept distinct from the integer
  family, which is what makes a boolean-as-float regression visible. Comparing
  exactly flagged 88 of 210 cases; folding plus skipping all-NULL columns brings
  that to 19, and those 19 are two named families tracked with their reason.

  DML runs as its own ordered battery, because those cases are stateful by nature:
  the same statement returns a different count the second time, which is exactly
  the convention under test.

  Verified by running the new harness against the pre-fix binary, where it reports
  precisely the twelve divergences it was built to catch and nothing else.

- **`chunks_exact` with a constant size becomes `slice::as_chunks`.** Rust 1.98's Clippy flags
  `chunks_exact` where a const-generic chunk size is known, and CI tracks stable,
  so every pull request started failing the Clippy gate on the day it rolled out.
  The rewrite is also better code: `as_chunks::<8>()` yields `&[[f32; 8]]`, so the
  lanes go straight into the vector type and the fallible `try_into().unwrap()`
  that ran on every iteration of both inner loops is gone. The hex-literal
  decoder gets the same treatment: its length is already known to be even, so the
  pair destructures directly with no indexing.

## [1.9.6] - 2026-08-19

Four contributions, and every one of them changes an answer a client reads: the
value of a string literal, the number of affected rows, the type of a boolean in
arithmetic, and the error code for a name collision. Two of them were returning
wrong data with no error at all.

**This is not a patch release.** Three behaviour changes and one operational one
are in the upgrade note in the installation docs. Nothing touches your data.

### Fixed

- **String literals containing a backslash-escaped quote are no longer
  mis-parsed by the pre-parser.** Several rewriters run over raw SQL before it
  reaches the parser, to cover MySQL syntax `sqlparser` does not accept. Each
  carried its own copy of the quote-tracking walk -- seven copies, none of which
  understood backslash escapes, which is MySQL's default and what PDO and
  `mysql_real_escape_string` emit. After `\'` the scanners believed they were
  back in code, so everything to the end of the literal was treated as
  rewritable:

  ```sql
  SELECT 'a\'b!c'                    -- returned a'b(NOT (c)), silently wrong
  SELECT CONCAT('a\'', '!b')         -- returned a'(NOT (b)), silently wrong
  INSERT INTO t SET n = 'O\'B, Jr.'  -- rejected with a syntax error
  ```

  All three are valid MySQL; the first two returned wrong data with no error at
  all. The seven scanners are replaced by one shared lexer that also understands
  doubled quotes, backtick identifiers (which take no backslash escape), and
  `--`, `#` and `/* */` comments -- none of which the old scanners handled
  either, so a `!`, comma or keyword inside a comment could be rewritten too.

- **Affected-row counts follow MySQL's changed-row convention.** MySQL reports
  rows *changed*, not rows matched, and upserts carry a specific convention on
  top of that. Every count below was wrong, and the 1-vs-2 distinction is the
  documented way a client tells an insert from an update — so
  `updateOrCreate`-style flows read the wrong answer:

  | statement | was | MySQL |
  |---|---:|---:|
  | `INSERT ... ON DUPLICATE KEY UPDATE`, row updated | 1 | 2 |
  | ... set to the values it already had | 1 | 0 |
  | ... one insert plus one update in one statement | 2 | 3 |
  | `REPLACE` replacing an existing row | 1 | 2 |
  | `UPDATE` that matched a row but changed nothing | 1 | 0 |

  All seventeen shapes in the new regression test were measured against MySQL
  8.4 rather than read off the manual, which documents only the 1-or-2 pair —
  not, for instance, that `REPLACE` with an identical replacement reports 1
  because no delete happens.

- **A boolean used as a number is an integer, not a float.** MySQL has no
  separate boolean type: a comparison, `!` or `NOT` yields `TINYINT` 0/1, so it
  belongs on the exact integer path. It was falling through to the float one, so
  `SELECT TRUE + 1` gave `2.0` where MySQL gives `2` — and likewise
  `(1 = 1) + 1`, `(2 > 1) + (3 > 2)`, `!0 + 1` and `-!0`. Clients that check the
  column type, or round-trip the value through a typed language, saw `DOUBLE`
  where MySQL gives `BIGINT`.

- **The MySQL error code no longer depends on the wording of the error message.**
  `Error::Catalog` carried only a string, so the code a client received was
  recovered by matching prefixes of the human-readable message — five
  `starts_with` checks and a `contains`. Rewording an error silently changed the
  code, and clients branch on exactly that: an ORM reports 1146 and 1054 very
  differently, and a migration tool may treat 1050 as success.

  `Catalog` and `Duplicate` now carry the kind explicitly, so the mapping is a
  `match` on an enum with no string inspection anywhere. One code changes as a
  result, which is the fragility itself showing: `CREATE VIEW` over an existing
  table name reported 1146 (no such table) because its message says "exists"
  rather than "already exists". MySQL answers 1050, and so do we now.

### Changed

- **Release binaries abort on panic instead of unwinding.** A panic in a
  connection task used to unwind that task alone and leave the process up — but
  if it unwound while holding one of the `std::sync::Mutex` guards the server
  keeps (session state, cluster state, the metrics registry), that mutex stayed
  poisoned for the lifetime of the process and every later `lock().unwrap()`
  panicked in turn. The result was a server that still accepted connections and
  passed a health check while failing every query.

  Aborting turns that into a clean crash — the same path the crash-recovery and
  soak/chaos suites already exercise on every run, against a storage engine that
  is crash-safe by design. **The process must be supervised**;
  `packaging/elyrasql.service` already sets `Restart=on-failure`, and
  `docs/deployment.md` now covers the container and orchestrator equivalents.

## [1.9.5] - 2026-08-19

Fifteen contributions, and the theme is boundaries: what the wire protocol will
accept, what an unauthorized user can reach, what a replica can claim, and how
much memory one statement may take. Seven of these close real holes.

**Four changes can stop a working deployment from starting or change what it
reports.** All four are in the upgrade note in the installation docs. Nothing
touches your data.

### Fixed

- **Bound parameters could escape their string in a commented placeholder.**
  A `?` inside a SQL comment was counted as a parameter, so its value was
  rendered into the comment; a value containing a newline then ended the comment
  and the remainder became executable SQL. Placeholder scanning is now aware of
  `--`, `#` and `/* */`.

- **A malformed multi-packet payload could panic the connection.**
  `PacketReader` copied buffered bytes without checking the destination's
  remaining capacity, so a large enough buffered leftover panicked instead of
  filling the buffer. Continuation-packet assembly is also bounded by
  `ELYRASQL_MAX_ALLOWED_PACKET`, which it was not before: a client could
  otherwise grow server memory without limit, before authenticating.

- **Column-level grants were not enforced outside the top-level `FROM`.**
  Derived tables, scalar subqueries, CTEs and set-operation arms bypassed column
  restrictions entirely, and column references in `GROUP BY`/`HAVING` were not
  collected, so a restricted column could be read through `GROUP BY secret`.
  Column grants inherited through a role were also not resolved.

- **A replica could acknowledge a log position it had never been sent**, which
  satisfied a `--sync-replicas` commit barrier without the write having been
  replicated — durability the server reported but did not have. Acknowledgements
  are now clamped to what was actually sent to that replica.

- **Partial or invalid cluster TLS silently ran in plaintext.** Setting only one
  of `ELYRASQL_CLUSTER_TLS_CERT`/`_KEY`, or pointing them at an unloadable
  certificate, logged a warning and continued unencrypted — so an operator who
  had configured TLS did not have it. Both now fail closed.

- **A failed Raft control plane no longer leaves the node running.** Its task
  was spawned and its error discarded, so a node could serve with a dead
  consensus loop.

- **`DISTINCT` and `GROUP BY` split numerically equal `DECIMAL` values.**
  In-memory grouping keys rendered `DECIMAL` through its debug representation,
  so `1.0` and `1.00` — the same number at different scales, which is what a
  `UNION` of differently-declared `DECIMAL` columns produces — keyed differently:

  ```sql
  SELECT DISTINCT v FROM (SELECT 1.0 AS v UNION ALL SELECT 1.00 AS v) t;
  ```

  returned two rows where MySQL returns one. Keys now canonicalise the scale,
  exactly at any `i128` magnitude. `GROUP BY` had a second copy of the same
  encoding in the analytics kernel and now shares one implementation, which also
  gives it the `UInt` handling it never had. On-disk index keys use a separate
  encoding and were never affected.

- **Exact window `SUM` above 2^53.** Integer window sums accumulated through an
  `f64`, so consecutive integers past 2^53 could not be represented. Frames
  containing only integers now sum exactly in `i128`; mixed frames use a range
  tree, so a frame sum no longer subtracts one prefix from another and cannot
  lose precision to cancellation. `AVG` divides by the count of numeric values,
  not the frame width.

- **Date and time parsing could overflow rather than reject.** Out-of-range
  years, hours, minutes and seconds are validated, and the epoch arithmetic is
  checked, so a hostile literal produces an error instead of a wrapped value.

- **`ai_embed()` ran before authorization.** Embedding calls were resolved before
  every statement-level permission check, so a user who could not run the
  statement could still make the server issue an outbound HTTP request carrying
  the configured API key. They are now resolved after the gates.

- **A DDL rewrite inside a transaction could exceed `ELYRASQL_TXN_MAX_BYTES`** by
  the size of the savepoint undo log, because the rewrite budget counted only the
  staged write set while the write path enforces both.

### Added

- **`ALTER TABLE ... ADD PRIMARY KEY` on a populated table rewrites in bounded
  memory**, building an unreachable storage generation in bounded commits and
  switching a small generation pointer atomically at cutover, then reclaiming the
  previous generation in the background and resuming interrupted cleanup at
  startup. 50–57% faster with roughly half the peak RSS on 20k–500k rows.
  Explicit transactions and multi-statement `ALTER` keep the original
  single-transaction path, now bounded by `ELYRASQL_TXN_MAX_BYTES`.

- **Scalable execution paths** for composite index ranges, correlated `EXISTS`,
  selective indexed joins, spill-backed `DISTINCT` (`ELYRASQL_DISTINCT_MAX_BYTES`,
  byte-bounded and cancellation-aware, with owner-only spill files), incremental
  window aggregation and bulk loading.

- **Fuzz targets for the wire protocol and the core parsers**, covering the
  pre-authentication surface that previously had none.

### Changed

- **`SHOW PROCESSLIST` shows only the caller's own connections** unless the
  account is `Admin`.

- **Slow-query and audit output is redacted.** String literals are replaced and
  credential statements (`CREATE USER`, `ALTER USER`, `SET PASSWORD`) are elided
  entirely; the audit log file is created owner-only on Unix.

- **There is no login lockout.** Locking an account on repeated failures let
  unauthenticated traffic deny service to a valid user, so the mechanism was
  removed rather than kept. `ELYRASQL_AUTH_MAX_FAILURES` remains as a logging
  threshold; `ELYRASQL_AUTH_LOCKOUT_SECS` is gone. Rate limiting that cannot be
  abused this way is not implemented yet, and the limitations page now says so
  instead of documenting a defence that no longer exists.

- **The Raft control plane refuses to bind to a non-loopback address without
  authentication.** Set `ELYRASQL_CLUSTER_SECRET`, bind to localhost, or opt out
  explicitly with `ELYRASQL_ALLOW_OPEN_AUTH`.

- **`ai_embed()` is bounded**: request size, response size, a 30-second timeout,
  at most eight concurrent calls and a capped cache. Its HTTP client moved to
  ureq 3; the proxy environment is deliberately not honoured, so an ambient
  `HTTP_PROXY` cannot reroute a request carrying the provider API key.

### Internal

- **Dependabot no longer rewrites the Rust toolchain pins.**
  `dtolnay/rust-toolchain@1.88.0` names a Rust version, not an action version, so
  an automated "upgrade" silently rewrote the MSRV gate and the release
  toolchain. The cargo group is also split by update type: in Cargo a 0.x minor
  bump is a breaking change, so one group let a single breaking update block ten
  safe ones.

- **The manual fuzz workflow validates its duration input** instead of
  interpolating it into a shell command.

## [1.9.4] - 2026-08-03

Seven contributions, and for the first time in a while none of them is a
correctness bug. This release is about the machinery around the engine: how it
is built, how it is shipped, and what it tells clients about itself.

Two changes can affect a working deployment, and both are in the upgrade note
in the installation docs: **the container image no longer has a shell**, and
**result-column metadata reports different (correct) values.** Neither touches
your data.

### Fixed

- **Result columns advertise their declared width and the right collation.**
  Every character column reported the unbounded `TEXT` capacity under a utf8mb3
  collation, so clients computed nonsense widths: PyMySQL reported **21845**
  for a `VARCHAR(32)` where MySQL 8.4 reports **128**, because it divides the
  advertised byte length by the charset's bytes per character. `VARBINARY(16)`
  reported 65535 rather than 16.

  Columns now carry the declared width from the sidecar added in 1.9.1, and the
  collation is `utf8mb4_0900_ai_ci` on character columns and `binary` on
  everything else, which is what MySQL sends and what clients key their length
  arithmetic off. `SHOW VARIABLES` already reported utf8mb4 everywhere; the wire
  disagreed with it.

  Checked field by field against MySQL 8.4: collations match on all ten types
  tested, widths on nine. The remaining gap is `INT`, reported as `BIGINT`/20
  where MySQL says `INT`/11 — the storage type is a 64-bit integer, and
  changing the advertised type also changes binary-protocol encoding, so it is
  left for its own change. The full comparison is in
  `docs/mysql-compatibility.md`.

  Tables written before 1.9.1 have no sidecar and keep the unbounded width.
  Nothing needs to be rebuilt.
- **`elyrasql serve` exits on Ctrl-C.** SIGINT was previously ignored, so the
  only way to stop a foreground server was `SIGTERM` or `SIGKILL`. It is a clean
  exit rather than a connection drain — in-flight connections are dropped, and
  `redb` keeps the database consistent regardless. Installing the handler also
  overrides an inherited `SIG_IGN`: a server started with SIGINT ignored will
  now exit on it.

### Changed

- **The container image is built `FROM scratch`** instead of Alpine: only the
  static binary, `passwd`/`group` for the non-root user, the data directory, and
  a writable `/tmp` for sort and aggregate spills. **22.3 MB → 13.6 MB
  (−39%)**, and no OS packages means no OS CVEs to triage.

  **There is no shell in the image.** `docker exec <container> sh` and anything
  built on it — debugging one-liners, shell-based health checks, init wrappers
  — no longer works; use the MySQL protocol from outside the container. This is
  the one change here that can break a working deployment. See
  `docs/deployment.md`, which also covers where spill files now live.
- **Release binaries are built with fat LTO** via a new `[profile.dist]`.
  `[profile.release]` stays on thin LTO, so local and CI builds are unaffected.
  Measured: full scan `COUNT` 2.79 → 1.68 ms, `GROUP BY` 2.21 → 1.76 ms, other
  workloads within noise; binary 6.7% smaller.
- **Release binaries are additionally profile-guided (PGO).** The release
  workflow trains on generated SQL dumps and the benchmark suite, then rebuilds
  with the merged profile. Measured cold on aarch64, six runs per side with a
  fresh server and data directory each: **index nested-loop joins −14.6%**
  (20.6 → 17.6 ms) and **vector index build −4.9%** (985 → 937 ms), with
  sub-2 ms workloads unchanged. Binary a further 13% smaller.

  The training set is load-bearing: a deliberately thinned one made the same
  code **32% slower**, because a profile optimises for what it saw and
  pessimises the rest. The release step therefore verifies a profile was
  actually produced before using it, and annotates the run when it was not — a
  release built without a profile is still a supported release, it just is not
  silently one. Details in `CONTRIBUTING.md`.

  Cost: about 2m45s per target, so roughly 8 minutes added to a three-target
  release. Nothing on PR builds.

### Internal

- **The SQL dump differential harness runs nightly.** Added in 1.9.1, it found
  the `DECIMAL`/`UNSIGNED` range gap on its first run and was then never wired
  into CI — so nobody noticed it had been broken since 1.9.1, because the
  testbench is a separate Cargo workspace whose lockfile goes stale on every
  version bump while `run.sh` runs `cargo run --locked`. A tool nobody runs is a
  tool that quietly stops working. Five schema models now run nightly against
  MySQL 8.4, comparing full table digests; the release checklist in
  `CONTRIBUTING.md` now covers the lockfile.
- **CI runs tests with `cargo-nextest`**: 5m44s → 46s wall for the same tests,
  because the suite is dominated by wire tests that each stand up a server and
  wait. Note that nextest does not run doctests; the workspace has none today.

## [1.9.3] - 2026-08-02

A small release: no behaviour changes, no new SQL, nothing to check before
upgrading. It exists because the change it carries is worth having sooner than
the next feature release.

### Changed

- **`WHERE` filtering on the streaming join paths takes a fast path.** An
  `AND`-connected `WHERE` is split at plan time and every simple
  `col <op> col` comparison resolved to column indices once, instead of
  resolving each reference twice per row — once for the value and again for the
  collation, each walk ending in a string comparison. Profiling put
  `predicate::matches` at 95% of CPU in the streaming aggregate path.

  Measured on this release's tree: the heaviest wire test drops from **14.5s to
  1.9s** in debug builds and 2.2s to 1.7s in release, and the full wire suite
  from 22.3s to 17.2s. Together with the nested-loop fast path in 1.9.2 the
  suite has gone from 73s to 17s in debug, which is the difference between a
  test run people wait for and one they don't.

  Release-mode gains are smaller, because this removes interpretive overhead the
  optimiser already handled. Anything the shape detector does not recognise —
  `OR`, expressions, literals — falls through to the unchanged evaluator; all of
  those were checked against MySQL 8.4 along with collation-sensitive
  comparisons and the `LEFT JOIN ... IS NULL` anti-join.
- The fuzz workflow uses `actions/upload-artifact@v7`, so every artifact action
  in the repository is on the same major.

## [1.9.2] - 2026-08-02

Eleven contributions, and a theme: **the things we never exercised were the
things that did not work.** A spilling sort that no test had ever made spill.
`SET` statements accepted and discarded. Result metadata nothing read back.
Virtual catalog tables nothing queried. Each was fine right up to the first time
something real depended on it.

Two return or lose data silently and are the reason to upgrade: an anti-join
that dropped its `WHERE`, and `SET autocommit=0` that committed anyway.

**Three changes tighten validation**, so statements that used to succeed can now
fail — a string longer than its `VARCHAR(n)`, and the two error-code corrections
below. No on-disk format change; 1.5.x through 1.9.1 open unchanged.

### Fixed — wrong or lost data

- **`LEFT JOIN ... WHERE nullable IS NULL` returned the rows it was meant to
  exclude.** A `WHERE` predicate over the nullable side was pushed beneath the
  outer join, which changes what NULL-extension means, so the standard
  anti-join idiom silently returned every row. It needed a compound `ON`
  (`ON a.id = b.id AND b.k = 'x'`) and the plain execution path — adding
  `ORDER BY` or `GROUP BY` gave the right answer, so the shape that was wrong
  was the bare one WordPress and Drupal generate for "rows without this meta
  key".
- **`SET autocommit=0` was accepted and discarded, so work committed anyway.**
  A second connection could see the "uncommitted" rows immediately, and
  `ROLLBACK` did nothing. An application building a transaction with
  `autocommit=0` rather than `START TRANSACTION` — which several drivers do by
  default — had the appearance of a transaction and none of the substance.
  `sql_mode` (including `ANSI_QUOTES`), `NO_AUTO_VALUE_ON_ZERO`,
  `FOREIGN_KEY_CHECKS`, isolation level and `group_concat_max_len` were
  discarded the same way and are now applied, with session values kept
  independent of the globals.
- **A spilling `ORDER BY` failed outright with `Bad file descriptor`
  (ESQL-60).** The external merge sort wrote each run through a handle from
  `File::create` — which opens **write-only** — and the merge phase then seeked
  that same handle back to 0 and tried to read it, so every sort that exceeded
  `ELYRASQL_SORT_MAX_ROWS` returned an I/O error instead of rows. Since that
  budget defaults to a million rows, it took an unbounded `ORDER BY` over a
  large table to reach, which is why nothing in CI or the benchmarks had ever
  written a run file: the sweep tops out at 8193 rows and the benchmark's
  unbounded sort stays in memory at 200k. The memory-bounded `ORDER BY`
  described in `BENCHMARKS.md` and `docs/performance.md` therefore never
  worked. Run files are now opened read-write, and a unit test forces a small
  budget so the spill path is exercised on every run — including the
  single-run case, which skips the k-way merge.
- **`SELECT` without `FROM` ignored `WHERE`, `LIMIT` and `OFFSET`.**
  `SELECT 1 WHERE 1=0` and `SELECT 1 LIMIT 0` both returned a row. MySQL's
  unsigned all-ones `LIMIT` sentinel with `OFFSET` is also accepted now.
- **Numeric string coercion was inconsistent per call site.** `'12' + 1` raised
  1366, `SUM(text_column)` returned `NULL` rather than a total, and
  `CAST('4.5x' AS DOUBLE)`, `ABS('-3q')` and `ROUND('2.7t')` all returned
  `NULL`. One shared MySQL-compatible coercion now covers arithmetic, unary
  numerics, casts, scalar functions, `SUM`/`AVG`, window fallbacks and the OLAP
  paths, preserving `NULL` while coercing malformed non-NULL strings to zero.

### Fixed — schema and metadata

- **Inline index prefix lengths (`KEY meta_key (meta_key(191))`) are accepted.**
  This is the DDL WordPress ships, so installation stopped at the first
  `CREATE TABLE`; it also drove a large cluster of Drupal failures. The prefix
  is parsed and the index covers the whole column, which is *stricter* than
  MySQL rather than looser.
- **Declared column types survive.** `TINYINT(1)`, `VARCHAR(n)`, `CHAR(n)` and
  exact numeric declarations were collapsed to coarse storage types, so
  `SHOW COLUMNS` reported `BIGINT` where MySQL reports `tinyint(1)` — the
  declaration every ORM reads to decide a column is boolean. Type names,
  widths, character lengths, precision and scale are now kept in a
  catalog-compatible sidecar and reported through `SHOW COLUMNS`,
  `SHOW CREATE TABLE` and `information_schema.COLUMNS`, and carried through
  `LIKE`, CTAS, `ALTER`, rename and drop. **`CHAR`/`VARCHAR` limits are now
  enforced** in strict mode.
- **`information_schema` constraint tables are complete.**
  `TABLE_CONSTRAINTS` and `CHECK_CONSTRAINTS` did not exist — and a missing
  virtual table raises 1064, which reads as *your SQL is wrong* rather than
  *this server lacks the table*, so Rails schema dumping, Django introspection
  and Adminer stopped on valid queries. `REFERENTIAL_CONSTRAINTS` is complete,
  and `COLUMNS.PRIVILEGES` and `ROUTINES.DTD_IDENTIFIER` are populated.
- **Result columns carry real metadata.** Every column arrived as
  `VAR_STRING`, length 1024, with no flags. Native `DATE`, `DATETIME`, `TIME`,
  `NEWDECIMAL` and `JSON` types are reported now, along with `NOT_NULL`,
  `PRI_KEY`, `UNIQUE_KEY`, `AUTO_INCREMENT` and `UNSIGNED` flags, per-column
  lengths and decimal scales — so a typed client stops hydrating dates and
  decimals as strings. Composite-index members are no longer marked
  individually unique.

### Changed

- **Nested-loop joins over a simple cross-relation comparison take a fast
  path**, skipping the row clone and the general predicate evaluator for pairs
  the condition rejects. The wire suite drops from **73s to 22s in debug**
  builds (release is unchanged — the optimiser already handled it), which is
  where CI and contributors spend their time. Anything the shape detector does
  not recognise falls through to the unchanged evaluator.
- **63 transitive dependencies removed** by moving `mysql_common` 0.32 → 0.37,
  including `bindgen`, `clang-sys`, `cmake` and `zstd-sys` — so the build no
  longer needs a C toolchain for crates we never used.
- All CI workflows are on `actions/checkout@v7` (Node 24).

## [1.9.1] - 2026-08-02

Four fixes for the same underlying blind spot: **rows of the statement being
executed were invisible to the checks that guard it**. A foreign key looked at
the table as it stood before the statement, a cascade did the same, and neither
followed a key that pointed at its own table. Add a fourth, unrelated, that had
simply never been checked at all — integer width — and the effect was a database
that accepted schemas and data MySQL refuses, and refused inserts MySQL accepts.

All four were found by differential testing rather than by a report, and each is
verified against MySQL 8.4 on identical data.

**Three of these tighten validation**, so statements that used to succeed may now
fail: a value too wide for its column, a duplicate column name, and
`DELETE FROM t` on a self-referencing table without `ON DELETE CASCADE`. Nothing
is rewritten on upgrade — a database cannot start rejecting data it already
holds — and there is no on-disk format change: 1.5.x through 1.9.0 open
unchanged.

### Fixed

- **A multi-row `INSERT` could not satisfy a self-referencing foreign key from
  its own rows (ESQL-58).** `INSERT INTO emp VALUES (1,NULL),(2,1),(3,2)` was
  refused with 1452 while MySQL accepts it: the key was checked against the
  table as it stood *before* the statement, so a row referencing one earlier in
  the same batch found no parent. Every dump tool batches inserts, which made
  any table with a `parent_id`-shaped key impossible to restore. Rows earlier in
  the statement (and the row itself, for `(5,5)`) now count — while a *forward*
  reference still fails, as it does in MySQL, because that is a genuine ordering
  error rather than a batching artefact.
- **A self-referencing `ON DELETE CASCADE` did not cascade (ESQL-59).** Deleting
  the root of a hierarchy left its children behind, pointing at a row that no
  longer existed — a table violating its own foreign key. The helper that finds
  referencing tables skipped the table being deleted from, so a key pointing at
  its own table never fired. Cascades now also run to a **fixed point**, so they
  reach grandchildren instead of stopping after one level, with a depth bound
  and a visited set so a cycle terminates. Relatedly, `DELETE FROM t` on a
  self-referencing table without `CASCADE` is now refused with 1451 like MySQL,
  instead of quietly deleting rows that were still referenced.
- **Integer width is enforced (ESQL-56).** `TINYINT` accepted 300, `SMALLINT`
  32768, `INT` 2147483648 — storage is 64-bit for every integer type, and
  nothing carried the declared width, so MySQL's 1264 never happened. Widths are
  now recorded and checked for `TINYINT`/`SMALLINT`/`MEDIUMINT`/`INT`, signed and
  unsigned, and maintained through `ADD`/`DROP`/`MODIFY COLUMN`.

  They live in a **separate catalog key**, not on `ColMeta`: `TableDef` is
  bincode-encoded and bincode is positional, so a new field would make every
  existing catalog undecodable. A table created before this release simply has
  no widths recorded and keeps the old behaviour until it is recreated.
- **`ADD COLUMN` accepted a name the table already had (ESQL-57)**, producing
  two identically named columns — one unreachable, both occupying a slot in
  every stored row, and DDL that could not be replayed. Now 1060 `42S21`,
  matching MySQL, on both `ALTER TABLE ... ADD COLUMN` and `CREATE TABLE`, and
  compared case-insensitively as MySQL does.

## [1.9.0] - 2026-08-02

**Upgrade promptly.** This release fixes two bugs that could return or write the
wrong data with no error at all, and one that could take the server down.

Seven contributions from [@HelgeSverre](https://github.com/HelgeSverre), landed
as a reviewed stack. Every entry below was verified against MySQL 8.4 on
identical data before merging — in several cases the *table contents afterwards*
were compared, not just the statement's return code, because the failure mode
was a successful-looking statement.

The pattern across all seven is the same one 1.8.0 started: these are not
features we were missing, they are places where we answered confidently and
wrongly. None of them came from a bug report.

### Fixed — wrong data

- **`NATURAL JOIN` and `JOIN ... USING` executed as cross joins.** The join
  condition was ignored entirely, so the result was a cartesian product
  presented as a join — no error, plausible-looking rows, and a row count that
  only looks wrong if you already know the answer. On two 2-row tables sharing
  two columns, `SELECT * FROM a NATURAL JOIN b` returned **4 rows where MySQL
  returns 1**, with the shared columns duplicated in the output. Both forms now
  match MySQL exactly, including the parts that are easy to get half-right: a
  `NATURAL JOIN` coalesces every shared column, a `USING (k)` emits the join
  column once and moves it to the front of the select list, and `SELECT k` after
  `USING (k)` is unambiguous rather than an error. Collation and coercion are
  preserved identically on the optimized and fallback join paths, so the fast
  path cannot disagree with the slow one.
- **A database qualifier was ignored, so writes aimed elsewhere hit local
  tables.** `UPDATE nosuchdb.t SET ...` and `DELETE FROM nosuchdb.t` executed
  against the local `t` and **reported success** — verified by inspecting the
  table afterwards: the row really was updated and another really was deleted.
  Reads behaved the same way, in `FROM`, in joins and in subqueries. A migration
  runner pointed at the wrong environment, a dump replayed with its original
  `db.table` names, or an ORM with a second connection could all modify data
  they never addressed. Qualifiers are now validated consistently across SELECT,
  CTEs, views, DML, DDL, routines, triggers, introspection and prepared
  statements, and invalid single-table `UPDATE`/`DELETE`/upsert targets are
  rejected **before any row changes**. `GRANT`/`REVOKE` scopes are parsed
  structurally at the same time, so a quoted dotted or wildcard-looking table
  name can no longer redirect a privilege grant.
- **`UPDATE ... SET unknown_qualifier.col = ...` succeeded without writing
  anything.** A typo in a column qualifier produced a successful statement that
  changed nothing — an application would log a save and move on. It is now
  rejected with MySQL's 1054 before the mutation runs.

### Fixed — crashes and lost objects

- **A chain of nested views could kill the server process.** Around 600 levels
  of stored views overflowed the native stack and aborted the whole process,
  taking every other connection with it — reachable by any account that can
  `CREATE VIEW`. Deep-but-legitimate nesting now grows the stack near the guard
  page, and a hard `MAX_QUERY_NESTING` bound catches the rest, including cyclic
  view definitions that no amount of stack can survive. The result is an
  ordinary query error with the session still usable. Stored views compose
  *already-parsed* queries, which is why the text-level complexity guard never
  saw this.
- **A failed `ALTER TABLE` could leave the table half-changed — or gone.**
  `ALTER TABLE t ADD COLUMN b INT, DROP COLUMN nosuch` failed *and* added `b`;
  `ALTER TABLE t ADD COLUMN c INT, RENAME TO nosuchdb.t2` failed *and* renamed
  the table away, so the next statement got `no such table`. Every `ALTER TABLE`
  now runs inside a private transaction checkpoint that rolls back catalog,
  rows, indexes, counters, foreign keys and renames together, while preserving
  prior work and client savepoints inside an explicit transaction.

### Fixed — queries that should have worked

- **A CTE was invisible from inside a subquery or a set-operation branch**, and
  reported as `1146 no such table`, which sends you looking in entirely the
  wrong place. `WITH a AS (...) SELECT ... WHERE id IN (SELECT id FROM a)` and
  `WITH a AS (...) SELECT * FROM a UNION ALL ...` both work now. CTE rewriting
  models declaration-point scope, shadowing, forward references and
  recursive-reference rules explicitly instead of substituting text, bounds
  expansion depth and width, cleans up failed materialization, and no longer
  lets a CTE capture a physical table of the same name at the wrong point.
- **Relation aliases are case-sensitive again.** `SELECT ... FROM t AS T WHERE
  t.id = 1` was accepted; MySQL rejects it. Column names and output aliases stay
  case-insensitive, and the lookup is Unicode-aware rather than ASCII-folded.

### Fixed — result metadata

- **A quoted identifier containing a dot was split down the middle.** Result
  metadata recovered the source table by re-parsing a joined `"table.column"`
  string, so a column `` `a.b` `` in a table `` `we.ird` `` came back as table
  `a`, column `b`. Qualifiers are now kept structured through planning and
  execution rather than flattened into a string and re-split. This corrects the
  metadata work added in 1.8.0.

### Known gaps

- **`ALTER TABLE ... ADD COLUMN` accepts a name that already exists**, producing
  a table with two identically named columns where MySQL raises 1060. Found
  while probing the `ALTER` atomicity fix; it is an input-validation gap rather
  than an atomicity one and is tracked in ESQL-57.
- Integer width remains advisory (see 1.8.0); `UNSIGNED` is enforced.

## [1.8.0] - 2026-08-01

A correctness release, and an unusually direct demonstration of why differential
testing is worth the trouble: **every bug below was found by asking MySQL what it
does, rather than by a report**. Four came out of reviewing 1.7.0's own
contributions, one from a contributed test harness on its first run, and one
from re-reading a CI log that everybody had already given up on.

Three of them were silent — a `CREATE TABLE ... AS SELECT` that lost half its
query, a column constraint that was enforced on some columns and not others, and
result metadata a client could not use — which is the kind that survives a test
suite written by the people who wrote the engine.

A minor rather than a patch bump: `INT UNSIGNED` columns now refuse negative
values they previously accepted, and several error codes changed to the ones
MySQL uses. Both are observable, even though both are corrections. There is no
on-disk format change and no migration — 1.5.x, 1.6.x and 1.7.x databases open
unchanged.

### Fixed — silent wrong behaviour

- **`CREATE TABLE ... AS SELECT` over an aggregate was truncated at the first
  parenthesis.** The preprocessor that strips MySQL table options (`ENGINE=`,
  `DEFAULT CHARSET`, ...) located the column list by looking for the first `(`
  in the statement. In a CTAS that paren usually belongs to the *query* —
  `COUNT(*)`, a derived table, any function call — so the statement was cut at
  that paren's partner: `CREATE TABLE t AS SELECT g, COUNT(*) AS c FROM u GROUP
  BY g` became `CREATE TABLE t AS SELECT g, COUNT(*)`, which then failed with
  `unknown column: g`. The stripper now declines any statement that is a CTAS or
  `LIKE` before it looks for a column list. **Materialized views run through
  CTAS**, so `CREATE MATERIALIZED VIEW v AS SELECT ... GROUP BY ...` — the main
  reason to want one — works for the first time (ESQL-54).
- **`UNSIGNED` is enforced on every integer width (ESQL-56).** Only
  `BIGINT UNSIGNED` mapped to the unsigned type; `TINYINT`/`SMALLINT`/
  `MEDIUMINT`/`INT UNSIGNED` were stored as *signed*, so the same schema was
  enforced inconsistently — `INSERT INTO t (unsigned_int_col) VALUES (-1)`
  succeeded and read back `-1`, while the identical insert into a
  `BIGINT UNSIGNED` column was refused. Laravel generates both shapes
  (`foreignId()` is an unsigned big integer, `unsignedInteger()` is not), so an
  application got the constraint on some columns and not others. Width is still
  advisory — every integer is stored as 64 bits, and that is now stated plainly
  in the [data types](docs/sql/data-types.md) page rather than left to be
  discovered.

  A column created by an earlier version keeps the type it was created with, so
  it goes on accepting negatives until the table is recreated; there is no
  migration and no on-disk change.

  Found by the differential SQL-dump harness in #26, on its first fixture.
- **`SHOW CREATE TABLE` now echoes `CHECK` and `FOREIGN KEY` constraints.** They
  were enforced but invisible, so a schema dumped through `SHOW CREATE TABLE`
  silently lost them and schema-diff tools saw a table that did not match the
  one they had. Referential actions are included (`ON DELETE CASCADE`), MySQL's
  implicit `NO ACTION` is not, and the emitted DDL is accepted back with the
  constraints still live.

### Fixed — client-visible metadata and errors

- **Result metadata names the source table again (ESQL-55).** MySQL puts the
  bare column name in the name field and the relation in the `table` field, and
  1.7.0 adopted the first half without the second — so a client had no way at
  all to tell the two `id` columns of a join apart: not by name (they collide,
  as in MySQL) and not by metadata. The qualifier was available all along, in
  the internal `"alias.col"` names, and was simply dropped when the output
  schema shortened them. It is now carried through to the wire for joins,
  single-table scans (reporting the alias, as MySQL does) and projected
  columns, and left empty for expressions and aggregates — which is also what
  MySQL reports. Verified column-for-column against MySQL 8.4 on seven query
  shapes.

  `Schema` carries this in a `serde(skip)` field, so the catalog encoding is
  byte-identical and existing databases are untouched; a test asserts that.
- **`t.*` works over a single-table scan.** `SELECT np_a.* FROM np_a` was
  refused with `unknown table qualifier` because a single-table scan carries
  bare column names, so there was no qualifier to match — while the same
  wildcard over a join worked. Naming the relation being read is now accepted;
  naming a relation that is not in the query still errors.
- **Out-of-range column values report MySQL's code.** Storing a value a column
  cannot hold answered 1366 (`ER_TRUNCATED_WRONG_VALUE`, SQLSTATE `HY000`);
  MySQL answers **1264** (`ER_WARN_DATA_OUT_OF_RANGE`, SQLSTATE `22003`), which
  is what a client checking for an overflow looks for.
- **Catalog errors report the MySQL code clients branch on.** Everything the
  catalog refused answered 1146 (`ER_NO_SUCH_TABLE`), so an unknown column
  looked like a missing table to an ORM. Unknown columns are now 1054
  (`ER_BAD_FIELD_ERROR`, SQLSTATE 42S22), a duplicate index name 1061, an
  unknown index 1176, and "already exists" 1050; anything unrecognised keeps
  1146.

### Fixed — test infrastructure

- **The soak/chaos suite can no longer hang a CI job (ESQL-53).** A connect
  attempt had no timeout of its own, so a server that accepted the socket from
  the listen backlog while mid-restart and never wrote the handshake blocked the
  chaos loop indefinitely — observed once as a job that sat silent for 45
  minutes before being cancelled by hand. Connects are now bounded and treated
  as "not ready" (the caller already retries until its deadline), worker joins
  time out with the worker's index rather than blocking, and the workflow has a
  45-minute cap so a hang is reported within the hour instead of burning a
  runner until the six-hour default.

### Known gaps

- **Integer width is advisory.** Every integer type is stored as 64 bits, so a
  value too wide for its declared column (`300` into a `TINYINT`) is accepted
  where MySQL raises 1264. The signedness *is* enforced, on every width, as of
  this release. Persisting the declared width would change the catalog
  encoding, so it is tracked separately in ESQL-56 with an approach that avoids
  that; `docs/sql/data-types.md` documents the current behaviour.

## [1.7.0] - 2026-08-01

A compatibility release, and one that arrived from outside: both halves came in
as pull requests from [@HelgeSverre](https://github.com/HelgeSverre), who ran the
migration and test suites of **four commercial Laravel codebases** against
isolated ElyraSQL instances, reduced every failure to a generic MySQL
reproduction, and checked the ambiguous ones against MySQL 8.4 rather than
guessing. The largest of those suites had 469 migration files; two complete
application suites passed 278 tests / 764 assertions and 169 tests / 762
assertions against ElyraSQL.

The theme is that **almost none of these were engine bugs**. They were places
where ElyraSQL answered a question correctly but *differently* — a column label,
a coercion under a session SQL mode, a version string, a metadata field — and
every one of those differences becomes a driver-specific workaround in somebody's
application. There are 103 new end-to-end tests through the MySQL wire protocol
covering them.

Two genuine wrong-results bugs were found on the way, and both had been present
for some time. Neither came from a report: one fell out of running a join battery
differentially against MySQL, the other out of the threshold sweep finally being
able to run.

Also in this release: **native Apple Silicon binaries**, built and tested on an
arm64 macOS runner in CI and attached to every tagged release from this one on.

No on-disk format change and no migration — a 1.5.x or 1.6.x database opens
unchanged, and a 1.7.0 database still opens in either. It is a minor rather than
a patch bump because the advertised MySQL version changes what version-gated
clients generate, and because `CREATE DATABASE` now refuses instead of quietly
succeeding.

### Fixed — wrong results

- **A fractional literal was rounded into an integer index range, shifting the
  result by a row.** `k > 1024.5` on an `INT` primary key means `k >= 1025`, but
  the bound was coerced the way an `INSERT` value is coerced — rounded to the
  nearest representable value — and the strict `>` was then applied to the
  *rounded* bound, dropping row 1025. Four lookup paths reused `coerce()`, which
  prepares a value for **storage**, to prepare a literal for **comparison**;
  those are different jobs. A bound now keeps its meaning by flipping its
  inclusivity when coercion moved the value, which is exact rather than
  approximate: coercion rounds to the nearest representable value, so nothing
  lies strictly between the literal and its coerced form. `=`, `IN` and
  `BETWEEN` have nowhere to record a flipped inclusivity, so an inexact literal
  declines the index and lets the scan's filter answer — closing `k = 1024.5`,
  which returned a row it should not have. Only the index paths were affected
  (`k+0 > 1024.5` was always right), and both directions were wrong: `<` matched
  one row too few before this release, `=` since the point lookup was written.
  Found by the threshold sweep at n=2048, where `AVG(k)` lands on `.5` and
  `WHERE k > (SELECT AVG(k) FROM a)` counted one short.
- **A join `ON` condition spanning both tables was hashed as an equi key**
  (carried from 1.6.0; see that entry). Verified again here by the join battery
  that now runs on every pull request.

### Added

- **Laravel migrations run unmodified.** MySQL index and foreign-key drop forms,
  ordered and limited `UPDATE`, column backfills for added columns, removal of
  indexes with dependent columns, rename/introspection metadata, collation
  metadata, index prefixes, and catalog results that honour the selected
  database.
- **Native Apple Silicon support is release-gated.** CI now builds and runs the
  full workspace test suite on an arm64 macOS runner using the minimum supported
  Rust toolchain. Tagged releases add an `elyrasql-<version>-macos-aarch64`
  archive and checksum alongside the existing Linux artifacts. The macOS build
  targets macOS 11.0, verifies the Mach-O architecture/minimum OS/signature, and
  is executed again after archive extraction.
- **103 end-to-end tests through the MySQL wire protocol**, plus unit and
  property regressions, covering every compatibility path changed here.

### Changed

- **`CREATE DATABASE` refuses instead of silently succeeding.** ElyraSQL is a
  single logical schema in one file, so reporting success made callers believe
  they had an isolated database when every connection still shares `elyra`. The
  *conditional* forms are honest no-ops and still succeed — `CREATE DATABASE IF
  NOT EXISTS` means "make sure this exists", which is what Laravel's
  `MigrateCommand`, container entrypoints and our own benches ask for — as does
  `DROP DATABASE IF EXISTS` for a database that does not exist here. An
  unconditional `CREATE DATABASE other`, or dropping the live database, now
  fails loudly.
- **`SELECT *` over a join returns MySQL's column labels.** The bare column name
  is returned and the qualifier belongs in the result metadata; ElyraSQL was
  inventing labels like `np_a.id`. Clients that key rows by name now see the
  same collisions MySQL produces, which is what their code expects.

- **The MySQL compatibility version advertised to clients is now 8.0.12.** The
  previous 8.0.0 prefix made Laravel and other clients suppress window-function
  SQL they can safely send to ElyraSQL; version-gated clients may now generate
  different queries after connecting.
- **The documented minimum Rust version is now 1.88.** The locked dependency
  graph already required 1.88 (notably `time` through the wire-protocol stack),
  so the previous 1.82 claim could not reproduce a locked build. The macOS CI
  lane now tests the corrected minimum directly.

### Fixed

- **MySQL coercion is aligned across session SQL modes** — unsigned values,
  integer and decimal rounding, invalid temporal input in non-strict mode,
  numeric string prefixes in comparisons (`'123tail'` compares as `123`, a
  string with no numeric prefix as `0`), and exact-decimal overflow.
- **Correct wire results** for explicit auto-increment IDs, transaction status
  in the result-set flags, prepared and dynamic result types encoded from the
  declared column type, and MySQL-compatible column metadata.
- **Query fixes:** correlated subqueries (including over joins), aggregated
  correlated join filters, grouped join ordering and projections, representative
  rows for grouped wildcards, scalar subqueries in `INSERT ... VALUES`, wildcard
  expansion in window projections, ordering by hidden source values, unordered
  DML limits, upserts on unique secondary-key conflicts, and inner-relation
  shadowing.
- **SQL dumps ingest byte-for-byte.** Exact decimal and hexadecimal literals are
  preserved, substitutions no longer reach inside quoted text, and observed SQL
  is truncated only on UTF-8 boundaries.
- **Build metadata now reports the real target.** `@@version_compile_os`,
  `@@version_compile_machine`, and their `SHOW VARIABLES` equivalents no longer
  claim that Apple Silicon builds are Linux/x86_64.
- **Crash-leaked sort and aggregation files are reclaimed on macOS.** Unix
  process liveness now uses a non-signalling `kill(pid, 0)` check instead of the
  Linux-only `/proc` filesystem, while treating ambiguous results as live.

### Known gaps

- Result metadata still reports an **empty `table` field** where MySQL reports
  the source table, so a client cannot disambiguate duplicate column names
  except by position (ESQL-55).

## [1.6.0] - 2026-07-29

A performance release built on one finding: **two slow-join reports were the same
defect measured from two directions**, and fixing it once turned into a rewrite of
how row-oriented paths handle rows. Row shapes that used to scale with the *width*
of a row now scale with what the query actually reads.

Measured on 200,000 rows, both binaries run alternately against the **same data
file** (medians of 5, two rounds; MySQL 8.4 on the same host for reference):

| shape | 1.5.1 | 1.6.0 | | MySQL 8.4 |
|---|---:|---:|---|---:|
| `ORDER BY int LIMIT 100`, 12-column rows | 95 ms | **31 ms** | 3.0x | 55 ms |
| `ORDER BY int LIMIT 100`, 3-column rows | 44 ms | **22 ms** | 2.0x | 28 ms |
| `ORDER BY text LIMIT 100`, 12-column rows | 98 ms | **39 ms** | 2.5x | 57 ms |
| 1:1 join on a PK, `COUNT(*)`, 12-column | 492 ms | **150 ms** | 3.3x | 91 ms |
| 1:1 join on a PK, `COUNT(*)`, 3-column | 270 ms | **106 ms** | 2.5x | 71 ms |
| 1:N join emitting 40M rows, 12-column | 33 298 ms | **1130 ms** | **29x** | 535 ms |
| 1:N join emitting 40M rows, 3-column | 12 112 ms | **768 ms** | **16x** | 529 ms |
| join + `ORDER BY ... LIMIT 100` | 514 ms | **157 ms** | 3.3x | 31 ms |
| `ORDER BY` with no `LIMIT` (control) | 1951 ms | 1964 ms | — | 1869 ms |
| `COUNT(*)` scan (control) | 3.0 ms | 3.0 ms | — | 9.7 ms |

The controls are the point of the table as much as the gains: an unbounded sort and
a plain scan did not move, so nothing was traded away. The per-change numbers in
the entries below are deltas against the build each change landed on, which is why
they are smaller than the release-over-release figures here.

It also removes a class of query that used to be *refused*: a non-equi join
(`ON a.id < b.id`, a `BETWEEN` band join) now streams instead of materialising
into the memory ceilings. And it fixes a **wrong-results** bug in join planning
that was found by verifying the above differentially against MySQL rather than by
a report.

A minor rather than patch bump: non-equi joins answer queries that previously
errored, which is observable behaviour. There is no on-disk format change and no
migration — 1.5.x databases open unchanged, and 1.6.0 databases still open in
1.5.x.

### Fixed

- **A join `ON` condition spanning both tables was hashed as if it were an equi
  key, returning wrong results (ESQL-51).** `ON a.v + b.v = 4` returned
  2 500 000 rows where MySQL returns 1 250 000, and `ON a.id + b.id = 5000`
  returned one row too many — silently, with no error. Side attribution
  (`refs_in_schema`) resolved column references through the resolver's
  bare-name fallback, so `b.v` matched the left schema's `a.v` and the whole sum
  was judged left-only; the partner was then hashed under the constant `4` and
  probed with `a.v + b.v` evaluated on the left row alone, where `b.v` resolves
  back to `a.v`. A qualified reference now has to match the qualifier when the
  schema is a joined (qualified) one; bare references and single-table schemas
  are unchanged, so ordinary equi joins keep their hash path. Found by running a
  join battery differentially against MySQL 8.4 while working on ESQL-39;
  present since joins on expressions were supported.

### Added

- **Non-equi joins stream instead of being refused (ESQL-39).** `ON a.id < b.id`,
  a `BETWEEN` band join, or any `ON` with no equality to hash on had no key to
  build a hash table from, so the chain declined and the whole product was
  materialised — where it hit the fail-safe ceilings added in 1.4.13/1.5.0. The
  ceilings had to *fill* before they could refuse: on 20,000 rows, a three-way
  `ON a.id < b.id` under `COUNT(*)` grew the server to **2136 MB** and then
  failed after 1.3 s.

  Such a step is now the same unkeyed step a comma cross join uses, with the
  `ON` condition applied per pair, streamed into the spilling sorter/aggregator.
  The same query keeps the server at its **34 MB** idle footprint and answers —
  or, when the work is genuinely astronomical, is interrupted by
  `ELYRASQL_QUERY_TIMEOUT_MS` with the session still usable. Being honest about
  the trade: memory is now bounded but the *time* is not, and the join row
  ceilings no longer bound these shapes, so a timeout is the right control.

  When an `ON` mixes an equality with other conditions (`ON a.k = b.k AND
  a.x > b.x`), the equality is still hashed and the rest applied as a residual,
  so that shape stays `O(n+m)` rather than becoming a nested loop. A residual is
  an `ON` condition, not a `WHERE`: pairs it rejects are *unmatched*, so a LEFT
  join still NULL-extends the left row.

  Verified against MySQL 8.4 on 5000-row tables: 15 join shapes (non-equi,
  band, `LEFT` with residual, equality-plus-residual, `GROUP BY` and
  `ORDER BY ... LIMIT` over each) all identical, 0 divergences, plus the 203-case
  differential battery, the 15-size threshold sweep and the robustness scenario.

### Performance

- **One row decoder instead of two (ESQL-52).** Full-row decoding went through
  `bincode`/serde while projected decoding used the hand-written decoder added for
  ESQL-49. The hand-written one is ~17% faster on a wide row containing text
  (47 ms vs 56 ms per 200k 16-column rows), so both paths now share it and
  `bincode` is kept only as the authoritative fallback for anything it does not
  recognise. End to end this is modest, because ESQL-49 already routes the hot
  shapes through the projected decoder: `SELECT DISTINCT` over a text column
  112 → 99 ms, a text-key join 1775 → 1718 ms, everything else within noise.

- **Streaming joins no longer allocate per emitted row (ESQL-50).** With decoding
  fixed by ESQL-49, what was left was allocation and copying per combination: a
  200k-row 1:1 join spent a third of its time merely *tearing down* the partner
  hash table. The join path was rebuilt around reuse and borrowing:

  - The combined row is assembled in one scratch buffer per chain depth and the
    consumer *borrows* it, so an aggregate that keeps nothing (`COUNT(*)`, `SUM`)
    or a top-N row that loses admission costs no allocation at all.
  - The left half is copied once per driving row instead of once per combination.
  - Partner rows are stored flat — `n` values per row in one allocation per join
    key — rather than a `Vec` per row inside a `Vec` per key. For a unique key
    that inner `Vec` existed to hold exactly one row.
  - Join keys are encoded into a reusable buffer when probing and stored inline
    (up to 22 bytes, which covers every integer and short string key), so neither
    building nor probing the table allocates per row.
  - A wide partner whose columns the query mostly ignores has only the *read*
    positions written per combination, the rest staying at the `NULL` laid down
    once per driving row.
  - Join keys and qualified column references are resolved to a column index once
    at plan time instead of by name per row; `predicate::eval_row` no longer
    builds a `String` for a qualified reference on every row it evaluates, which
    helps filters and `ORDER BY` keys too, not just joins.

  Measured on 200k rows (medians of 5): 1:1 join on a primary key **214 → 132 ms**;
  a 1:N join emitting 40M rows **8621 → 981 ms** with 12-column rows and
  3741 → 765 ms with 3-column rows — so the width sensitivity that identified the
  original defect is gone (1.28x, from 2.3x). Joined `ORDER BY ... LIMIT`
  224 → 138 ms. Non-join shapes are unchanged, as intended.

  Two measurements changed the design and are worth recording. Choosing the copy
  strategy per row cost 24% on a 40M-row join *even when the branch never went the
  other way* (739 → 917 ms), so the strategy is a const parameter and chains that
  cannot benefit are compiled without the branch. And selective copying is only
  faster when it skips enough columns — a 7-column partner got slower with it —
  so the cheaper strategy is chosen per join from the widths.

- **Row paths no longer decode columns the query never reads (ESQL-49, covering
  ESQL-47 and ESQL-48).** Two reports — joins being slow, and `ORDER BY ... LIMIT`
  being slow — turned out to be the same defect measured from two directions:
  row-oriented paths materialised every column of every row. Since a row is one
  encoded blob, each unread `TEXT` column costs a `String` allocation, so the
  cost scaled with row *width* rather than with anything the query asked for.

  Both paths now decode only the columns a query references. Unread columns are
  skipped in place and left as `NULL` placeholders **at their original
  positions**, so filters, projections, `ORDER BY`, aggregates and nested join
  steps keep indexing rows exactly as before — no index remapping, and therefore
  no class of silently-wrong results.

  - `ORDER BY ... LIMIT k`: the sorter grew an admission test (`Sorter::admits`),
    which is the same comparison `push` makes. The scan evaluates the sort keys
    from a partial row, asks whether the row would be kept, and decodes the full
    row only if it would. With `LIMIT 100` over 200k rows that is ~199,900 rows
    that are no longer built and immediately dropped. Measured on 200k rows,
    12 columns: **94 ms → 29 ms** (3.2x); narrow rows 45 ms → 21 ms.
  - Streaming joins: the join chain is now resolved (catalog only) before any row
    is read, so the combined schema — and with it the set of columns the query
    reads — is known before both the partner hash tables and the driving scan
    decode anything. Join keys are always materialised, whatever the projection
    says. Measured on a 200k-row 1:1 join of two 12-column tables:
    `COUNT(*)` **488 ms → 226 ms**, and the width sensitivity that identified the
    defect flattened (wide/narrow 1.8x → 1.35x).

  `SELECT *`, rewritten `RIGHT` joins (whose output columns are permuted after
  the join) and any expression that can't be attributed to columns statically
  decode every column, exactly as before. Verified with the 203-case MySQL
  differential battery (0 divergences), the threshold sweep at all 15 sizes
  (51/51 identical at each), the robustness scenario (13/13 invariants) and the
  full workspace test suite.

### Notes

- **`ESQL-47` and `ESQL-48`, filed against 1.5.1, are both closed by this release.**
  They were reported as separate problems (joins 10-16x MySQL; `ORDER BY ... LIMIT k`
  ~2x) and turned out to be the same defect — row-oriented paths materialising every
  column of every row — which is why they were fixed once, as [ESQL-49], rather than
  patched twice.
- **The honest trade in non-equi joins:** memory is now bounded but *time* is not, and
  the join row/byte ceilings no longer bound those shapes. An `O(n x m)` join answers
  instead of being refused, so bound it with `ELYRASQL_QUERY_TIMEOUT_MS`, which
  interrupts one promptly and leaves the session usable. There is still no
  index-driven inequality (band) join, which is where MySQL wins these outright
  (`ON b.id BETWEEN a.id AND a.id + 2`: 32 ms there, 3507 ms here). Documented in
  [limitations](docs/limitations.md) rather than left to be discovered.
- **Attempted, measured and reverted:** `Value::Text(Arc<str>)`, to make text clones a
  refcount bump ([ESQL-52]). It is a trade, not a win — an `Arc<str>` costs ~25% more
  to build and ~60% more in a build/read/drop cycle, so a text-key join gained 19%
  while a plain `WHERE s LIKE '...'` scan lost 38%. Filters and scans are more common
  than fanout joins on text keys, so it was reverted rather than shipped on the
  strength of the one number that motivated it. The measurements are on the issue so
  the experiment is not repeated blindly. What survived is the decoder unification
  above.
- **Verification for the whole release**, all against a reference MySQL 8.4 on the same
  host: the 203-case differential battery (0 divergences), the threshold sweep (51/51
  queries identical at each of 15 row counts bracketing every internal threshold), a
  20-shape join battery written for this work (non-equi, band, `LEFT` with residual,
  equality-plus-residual, multi-step chains, NULL keys, `GROUP BY`/`ORDER BY` over
  each — 0 divergences), the robustness scenario (13/13 invariants including
  crash-recovery and resource exhaustion), the full workspace suite, clippy and fmt.
- **No migration.** No on-disk format change: 1.5.x databases open unchanged, and
  databases written by 1.6.0 still open in 1.5.x. Verified by round-tripping a
  database between the two builds, including non-ASCII text, JSON, NULLs and a text
  index lookup.

[ESQL-47]: https://wirelabs.youtrack.cloud/issue/ESQL-47
[ESQL-48]: https://wirelabs.youtrack.cloud/issue/ESQL-48
[ESQL-49]: https://wirelabs.youtrack.cloud/issue/ESQL-49
[ESQL-52]: https://wirelabs.youtrack.cloud/issue/ESQL-52

## [1.5.1] - 2026-07-29

A hardening patch found by auditing 1.5.0 rather than by a bug report: the collation
migration introduced in 1.5.0 held every write for a table in memory, which could
exhaust memory **at startup** on a large database -- a failure mode worse than any
query failing, because the server never comes up.

### Fixed

- **The collation migration could run out of memory on a large table (ESQL-44).**
  All index entries and re-keyed rows for a table were accumulated into one `Vec`
  before a single commit. Measured on a table with a non-ASCII text primary key and a
  text index: **441 MB at 300k rows**, growing linearly to **954 MB at 900k**. A table
  an order of magnitude larger would not have started at all.

  Writes are now flushed per scan batch, old index entries are deleted in batches
  before the rebuild, and the duplicate-detection set is scoped to the current batch
  (rows from earlier batches are already committed, so a storage probe finds those).
  Peak memory at 900k rows: **954 MB → 437 MB**, and now sub-linear — 3x the rows
  costs 1.27x the memory rather than 3x.

  Batching replaced per-table atomicity with **idempotent resume**: an already
  re-keyed row encodes to the key it is already stored under, and the version marker
  is only written once every table completes, so an interrupted upgrade is simply
  redone on the next start. The 1.5.0 documentation claimed per-table atomicity and
  has been corrected rather than left to mislead.

  Collision reporting is unchanged and was re-verified across the new batch boundary:
  a colliding pair seeded 6000 rows apart is still caught, names both keys, and
  refuses to start.

### Notes

Also audited and found **not** to be problems, recorded so the checks are not repeated
blindly: usernames are compared as raw bytes and are unaffected by the accent-
insensitive collation (`ådmin`, `admın`, `ADMIN` are all rejected against an `admin`
account); privilege enforcement, hostile-input handling and the durability invariants
are unchanged.

Two long-standing performance gaps were measured and filed rather than rushed:
joins that emit many rows are 10-16x MySQL ([ESQL-47]) and `ORDER BY ... LIMIT k` on
an unindexed column is ~2x ([ESQL-48]). Both were verified against a 1.4.15 binary and
are **not** regressions from 1.5.0. They sit in the hot join and sort paths, where
four wrong-results bugs have shipped before, so they get their own focused work.

[ESQL-47]: https://wirelabs.youtrack.cloud/issue/ESQL-47
[ESQL-48]: https://wirelabs.youtrack.cloud/issue/ESQL-48


## [1.5.0] - 2026-07-29

A behaviour-changing release: the default collation becomes MySQL's
`utf8mb4_0900_ai_ci`, so non-ASCII text sorts and compares by base letter. That
changes **which rows a query returns** for Nordic and other European text, and it
changes the bytes under which text is stored -- so existing databases are migrated
automatically on open. Alongside it, comma cross joins now stream instead of being
materialised, which was the last shape that could exhaust memory.

The threshold sweep against MySQL 8.4 now passes with an **empty allowlist**: all 51
queries at 15 row counts return byte-identical results. Every previously tolerated
divergence is gone.

**On-disk change:** text indexes and text primary keys are re-keyed on first open by
1.5.0. The migration runs before connections are accepted and commits one table at a
time, so a crash leaves each table fully on one side. Databases whose indexed text is
pure ASCII are not rewritten. Downgrading to 1.4.x after upgrading is not supported.

### Changed

- **The default collation is now `utf8mb4_0900_ai_ci`, matching MySQL 8 (ESQL-44).**
  The default character set was already `utf8mb4`. The default collation was
  `utf8mb4_general_ci`: case-insensitive but *accent-sensitive*, ordering non-ASCII
  text by codepoint. That put `Ærlig` after `zz` and made `WHERE s > 'cat'` match a
  different set of rows than MySQL — wrong answers for Nordic and other European
  text, not merely a different sort order.

  Text now folds to the base letters MySQL gives the same primary weight, including
  the expansions: `æ`→`ae`, `ß`→`ss`, `œ`→`oe`, `ø`→`o`, `å`→`a`, `é`→`e`. So
  `'café' = 'cafe'`, `'Straße' = 'Strasse'`, and ordering interleaves with ASCII:
  `Ærlig, ål, Ape, ape, cafe, café, cat, øl, Strasse, Straße, zz`.

  The folding table is **derived from MySQL's own weight strings** rather than
  written by hand, so it cannot disagree with the collation it implements. (Reading
  the spec through the `mysql` CLI, which connects as `latin1_swedish_ci`, initially
  reported `'Æ' = 'æ'` as false — measuring through a correctly configured client
  was necessary to get this right.)

  **The advertised collation string changed in the same release as the semantics,
  never before it.** Reporting `utf8mb4_0900_ai_ci` while implementing something
  else would mislead ORMs and migration tools that read `@@collation_server`.

  *Known limitation:* characters with their own primary weight in MySQL (`þ`, `ŋ`,
  `ı`) are case-folded but not reduced to ASCII, and non-Latin scripts order by
  codepoint rather than full UCA weights.

- **Automatic migration for existing databases (ESQL-44).** The collation folding
  feeds the on-disk key encoding, so this changes the bytes under which text is
  stored: secondary indexes, `UNIQUE` constraints and **text primary keys**. Without
  a migration a row written as `æble` would afterwards be looked up as `aeble` and
  not be found — silent row loss.

  Databases now carry a collation version. On open, an older database has its text
  index entries rebuilt and its text-primary-key rows re-keyed, before any connection
  is accepted, so no query can observe a half-migrated keyspace. The migration is
  idempotent and the version marker is written only once every table is done, so an
  interrupted upgrade resumes on the next start. Two rows
  whose keys become equal under the new folding (`æ` and `ae`) are reported as a
  collision naming both keys rather than one silently overwriting the other.

  **Pure-ASCII keys fold identically and are not rewritten**, so most databases
  migrate with no data movement at all.

- **Window functions are 25–35% faster (ESQL-46).** The projection was rebuilt for
  every row: `map_expr` cloned the whole expression tree, the window list was searched
  by *deep* `Expr` equality, a literal node was allocated from the value, and the
  result was re-interpreted — per row, per projection item. Each item is now classified
  once (is a window call / contains one / contains none), so the ordinary shapes do no
  expression work at all. Partition keys are also raw collation bytes instead of a
  `String` built by mapping each byte through `as char` (which re-encodes every byte
  ≥ 0x80 as multi-byte UTF-8) with a clone per row, and an unpartitioned window skips
  the hashing entirely. Measured on 200k rows: `LAG`/`LEAD` **48.5 ms → 32.9 ms**
  (parity with MySQL), `SUM` over a partition **64.5 ms → 40.9 ms**, partitioned
  `ROW_NUMBER` **77.0 ms → 54.0 ms**. The remaining gap is materialising every row
  before computing, which needs streaming windows.

### Added

- **Cross joins now stream, so their product is never buffered (ESQL-39).** A
  comma-separated cross join (`FROM a, b, c WHERE ...`) was the shape that grew the
  process to **97 GB** before the OS killed it, and after 1.4.13 it was merely refused
  by the row ceiling. It is now streamed: the join chain gained an *unkeyed* step, and
  one driving row's expansion recurses per step instead of being collected, so memory
  is O(chain depth) rather than O(product). Partners are still materialised — bounded
  by their table size, exactly as the existing keyed steps are — but the product is
  not, and the product is what explodes. Measured: `COUNT(*)` over 27 million
  combinations completes with resident memory **flat at 16 MB**, and the original
  4000³ workload peaks at **19 MB** instead of 97 GB. `GROUP BY`, `ORDER BY … LIMIT`,
  aggregates, and a comma entry mixed with an explicit `JOIN` all stream too, and all
  match MySQL 8.4 exactly.

  The shapes the chain still declines — non-equi joins, `FULL`, derived tables, a
  partner larger than the row cap — continue to materialise and remain bounded by the
  ceilings below.
- **Materialising joins are now bounded by memory, not just row count (ESQL-39).**
  The 1.4.13 ceilings counted rows, which is a poor proxy: 20M rows measured about
  5.4 GB for a narrow schema, but a wide row costs many times a narrow one for the
  same count, so the row ceiling could be satisfied while memory was not.
  `ELYRASQL_JOIN_MAX_BYTES` (default 2 GiB) bounds the bytes buffered across all
  concurrent joins, with each join sampling the width of the rows it actually emits
  (left ++ right, not just the driving row — sampling only the left side
  under-estimated a two-table join by roughly half). Verified with 1.5 KB rows and
  eight concurrent cross joins against a 512 MiB ceiling: the byte ceiling is what
  binds (14 604 refusals naming it, none naming the row ceiling), the process stays
  healthy, and a legitimate join afterwards still works, so nothing leaks.

  Documented honestly as **approximate**: reservations are taken in blocks and the
  allocator retains freed memory, so peak RSS ran ~2.3x the ceiling in that test.
  It is a safety net that keeps the process alive, not an accounting guarantee.
  Real spilling for the shapes that still materialise remains open on ESQL-39.

### Fixed

- **A statement containing non-ASCII text could panic the connection.** The keyword
  sniffers that detect user-management and procedure statements sliced the SQL by
  byte offset (`sql[..kw.len()]`), which panics when that offset lands inside a
  multi-byte character: `SELECT 'æ'='ae'` has a character spanning bytes 8..10 and
  `"drop user"` is 9 bytes long, so the worker aborted and the client saw a lost
  connection. Both sniffers now compare bytes. Found by running the release
  reproduction against the Docker image rather than trusting a clean test suite —
  the accent-insensitive collation makes such literals ordinary, so this moved from
  obscure to reachable.

- **`ORDER BY` on a non-projected column failed alongside a window function.**
  `SELECT amt, RANK() OVER (ORDER BY amt) FROM t ORDER BY id` was rejected with
  "ORDER BY references unknown output column", while the same query without the window
  function worked and MySQL accepts both. The window path only had the output columns
  to sort by; it now falls back to the base row, which is still index-aligned with the
  output. Found by a regression test written for the optimisation below — the test
  caught a compatibility gap rather than a regression.


## [1.4.15] - 2026-07-28

Query-planning release. Three related defects made ElyraSQL do far more work than
necessary on ordinary filters, all found by measuring against a reference MySQL
rather than by inspection:

- a range on a secondary index was executed as an index walk **regardless of how much
  of the table it matched**, so `WHERE amt > 0` cost 124 ms where the identical row
  set written as a non-index-usable `amt <> -1` cost 2.7 ms;
- `col IN (...)` was not recognised as index-usable **at all**, so even a five-element
  list scanned the whole table;
- and when a scan *was* right, `IN` was interpreted per row, so a 500-element list
  meant 100 million comparisons.

Measured on 200 000 rows: `amt > 0` **124 ms → 16.5 ms**, `IN (500 literals)`
**102 ms → 5.7 ms**, `IN (5 literals)` **4.5 ms → 1.3 ms**, and a scalar-subquery
filter **68.7 ms → 12.2 ms** — the last one had been recorded as a separate problem
and turned out to be the range defect all along. Several of these are now faster than
MySQL on the same data.

Because plan selection changed, correctness was verified more widely than usual: the
threshold sweep against MySQL 8.4, the 203-case differential battery, and the client
suites (Laravel/Eloquent, PHP native prepares, PyMySQL). That last group earned its
place — it caught a regression in this very work, described below. No on-disk format
change.

### Fixed

- **`col IN (...)` on an indexed column now uses the index (ESQL-46).** It was not
  recognised as index-usable at all, so even `g IN (1,2,3,4,5)` scanned the whole
  table and tested membership per row — 4.51 ms against MySQL's 0.33 ms, which does
  five index lookups. Values are now looked up through the index and unioned by
  storage key. Keys are collected before any row is fetched, so a list covering too
  much of the table (the same budget as a range) falls back to a scan having paid
  only for key lookups, and the rows that do qualify are fetched in one batched read
  rather than one per value. Measured on 200k rows: `IN (5 values)` **4.51 ms →
  1.26 ms**. Long lists are handled by the compiled predicate (below) rather than the
  index.
  List elements are coerced to the column's type before being encoded as keys —
  PDO binds integers as quoted strings, so `id IN ('1','2')` on an INT primary key is
  the ordinary shape from Laravel's `whereIn`; without coercion the lookup found
  nothing where a scan found the rows.
- **`IN` is now a set membership test in the compiled predicate (ESQL-46).** When a
  scan is the right plan, `column IN (numeric literals)` compiles to a hash-set test
  instead of walking the list for every row — 500 literals over 200k rows was 100M
  comparisons. Values are hashed canonically so `0.0`/`-0.0` agree, and the set's
  span is exposed as zone-map bounds so chunks outside it can still be skipped.
  Measured on 200k rows: `IN (500 literals)` **101.8 ms → 5.7 ms** (0.62x MySQL),
  `IN (subquery ~500)` 81.2 ms → 30.8 ms, and `IN` on an unindexed column 3.3 ms
  (0.35x MySQL). Shapes whose three-valued semantics the compiled form cannot
  reproduce — a `NULL` element, a non-numeric column, a non-literal element, an empty
  list — are declined so the interpreter keeps ownership of them.
- **A secondary-index range was used regardless of how much of the table it matched
  (ESQL-46).** An index range fetches every matching row by key, which is roughly an
  order of magnitude dearer per row than a sequential decode, so a wide range was far
  slower than simply scanning: `COUNT(*) FROM perf WHERE amt > 0` took **124 ms**,
  while the identical row set expressed as `amt <> -1` — not index-usable, therefore
  scanned — took 2.7 ms. Ranges now fall back to a scan past
  `ELYRASQL_INDEX_RANGE_MAX_FRACTION` (default 6%) of the table, decided *after* the
  index keys are walked but *before* any row is fetched, so a misjudged range costs
  only a key-only walk. Row counts come from `ANALYZE` statistics when present,
  otherwise from a key count cached per table and write epoch. Primary-key ranges are
  untouched, being sequential reads.

  Measured on 200k rows: `amt > 0` 124 ms → **16.5 ms**, `amt > 49999` 62.8 ms →
  9.2 ms, `g > 250` 50.1 ms → 9.0 ms, and selective ranges unchanged (`amt > 99000`
  1.2 ms). This also removed what looked like a separate scalar-subquery problem:
  `WHERE amt > (SELECT AVG(amt) FROM perf)` went 68.7 ms → **12.2 ms**, now slightly
  faster than MySQL — the subquery was never the cost, the wide range was.

### Added

- **Scenario suite runs in CI** (`.github/workflows/scenarios.yml`). The
  threshold-sweep, robustness and security scenarios added in 1.4.14 now gate every
  push and pull request, plus a nightly run:
    - *Threshold sweep* replays one query battery at row counts bracketing each
      internal threshold and diffs against a real MySQL 8.4 service. Known
      divergences are allowlisted by **exact SQL** with the issue that will remove
      them; a near-miss of an allowlisted query still fails, which was verified
      deliberately (`ORDER BY s ASC` is not covered by the entry for `ORDER BY s`).
    - *Robustness* asserts durability and concurrency invariants against a server it
      repeatedly `SIGKILL`s.
    - *Security* gates on per-action privilege enforcement and hostile input; the
      performance section is skipped there, since ratios on a shared runner are too
      noisy to gate a build.
  This closes the gap that let three wrong-result bugs reach released versions:
  every one of them hid *below* the thresholds the previous tests exercised.

## [1.4.14] - 2026-07-28

**Correctness release — upgrade from 1.4.13 is strongly recommended.** Two aggregate
bugs in 1.4.13 returned *wrong values* without any error. `COUNT(DISTINCT)` was
affected in both directions at once: it was multiplied by the parallel worker count
(so the answer depended on the machine's CPU count) and simultaneously deflated by
key collisions. The two defects partly cancelled, which is exactly why they survived
release. `GROUP_CONCAT` also ignored its `ORDER BY` entirely.

These were found by a new threshold-sweep scenario harness that replays one query
battery at sizes bracketing every internal threshold and diffs every result against
a reference MySQL 8.4 — built because the wrong-result bugs fixed in 1.4.13 had all
hidden *below* those thresholds. Robustness and security were verified in the same
pass: 13/13 durability and concurrency invariants hold (acknowledged commits survive
`SIGKILL`, no torn transactions after a mid-write kill with six concurrent writers,
totals conserved across ~3000 concurrent transfers) and 21/21 privilege and hostile-
input checks pass. No on-disk format change.

### Fixed

- **DISTINCT aggregates were multiplied by the parallel worker count (ESQL-42).**
  Present in 1.4.13 and earlier. `COUNT(DISTINCT g)` returned `8 x workers` for 8
  distinct values, so the answer **depended on the machine's CPU count** and was
  only correct with a single worker. Parallel aggregation merges partial results
  additively, which is right for COUNT/SUM/MIN/MAX but double-counts a value seen
  by two workers. `SUM(DISTINCT)` and `GROUP_CONCAT(DISTINCT)` were wrong the same
  way; `AVG(DISTINCT)` *looked* correct only because numerator and denominator were
  inflated equally, which is why spot checks missed it. DISTINCT counts are now
  derived from the merged set, and aggregations containing a DISTINCT stay on the
  single-pass path. Verified identical for 1/2/4/8/16 workers on 20k rows and
  differentially against MySQL 8.4.
- **`GROUP_CONCAT` ignored its `ORDER BY` (ESQL-43).** The clause parsed but was
  never applied, so values were concatenated in scan order --
  `GROUP_CONCAT(s ORDER BY s DESC)` returned the same string as with no ordering.
  Sort keys are now collected per value and applied when the aggregate finishes, so
  the result is well-defined even when partial aggregates are merged. Fixing it
  exposed a second defect: sort-key columns were not declared as columns the
  aggregate reads, so the scan decoded them as NULL, every key compared equal and
  the values silently stayed in scan order -- only visible when ordering by a column
  other than the concatenated one. Verified against MySQL 8.4 across 12 shapes
  (ASC/DESC, multiple keys, DISTINCT, `SEPARATOR`, and per group).
- **`COUNT(DISTINCT)` undercounted (ESQL-45).** Present in 1.4.13 and earlier, and
  the same root cause as the join-key bug fixed in 1.4.13 (ESQL-40) in a second
  place: the aggregator's distinct set was keyed by a collation key pushed through
  `from_utf8_lossy`, so values whose encoding contained a non-UTF-8 byte collided.
  `COUNT(DISTINCT g)` over 500 distinct integers returned **258**. It stayed hidden
  because ESQL-42 inflated the same results by the worker count while this deflated
  them, so the two bugs partly cancelled. The set is now keyed on raw bytes, which
  also means merging partials unions it correctly -- so `COUNT(DISTINCT)` keeps its
  parallelism (200k rows: 17.7ms single-threaded, 2.7ms on 16 workers), and only
  aggregates whose *value* merges additively (`SUM`/`AVG`/`GROUP_CONCAT`/`STDDEV`/
  `VAR` with DISTINCT) stay single-pass.
- **Integer-returning functions over an aggregate came back as text.**
  `LENGTH(GROUP_CONCAT(s))` reached the client as the string `"23"` instead of the
  number `23` (likewise `CHAR_LENGTH`, `ASCII`, `INSTR`, and the date-part
  functions), because computed-column type inference defaulted to `Text`. They are
  now typed as integers, so arithmetic and client-side decoding behave as in MySQL.

### Added

- **Threshold-sweep scenario harness** (`tests/scenarios/`). Both wrong-result bugs
  fixed in 1.4.13 (and ESQL-42 above) shipped because every existing test sat
  *below* the internal thresholds where they lived. The harness replays one query
  battery at sizes bracketing each threshold (1, 2, 127, 128, 129, 255, 256, 257,
  2047, 2048, 2049, 4095, 4097, 8193) and diffs every result against a reference
  MySQL 8.4, so a bug that only appears past a byte boundary, a join-strategy switch
  or a spill partition surfaces as a divergence.

## [1.4.13] - 2026-07-28

**Correctness release — upgrade from 1.4.12 is strongly recommended.** Two bugs in
1.4.12 returned *wrong results* for ordinary joins: hash-join keys collided for
integers in 128..255 (so a 1:1 join could return a cartesian product), and a bare
aggregate over a join appended 256 spurious zero rows. Neither raised an error, so
affected queries looked like they worked. Both are fixed and covered by the
differential battery, which grew from 183 to 203 cases against real MySQL 8.4.

The release also stops a single query from being able to kill the process
(unbounded join buffering), keeps the server responsive under CPU-heavy queries
without any configuration, and makes `ELYRASQL_QUERY_TIMEOUT_MS` genuinely
enforceable. No on-disk format change.

### Fixed

- **Wrong join results: the hash-join key was corrupted (ESQL-40).** Present in
  1.4.12. The key was a collation key pushed through `from_utf8_lossy`, but a
  collation key is an order-preserving **binary** encoding — so every byte that is
  not valid UTF-8 became U+FFFD and unrelated values collided into one key. Every
  integer in **128..255** hashed identically, so `SELECT COUNT(*) FROM t a JOIN t b
  ON a.id = b.id` on 300 rows returned **16556** instead of 300: those 128 ids
  formed a cartesian product. It affected ordinary equi-joins (hash join and the
  streaming N-table path) on integer keys in that range and on non-ASCII text keys;
  small tables escaped it only because the index nested-loop path handles them.
  The hash tables are now keyed on the raw collation-key bytes. Verified exact for
  n = 10…5000, zero mismatched pairs, and 9 join shapes matching real MySQL 8.4.
- **A bare aggregate over a join returned 256 spurious zero rows (ESQL-41).**
  Present in 1.4.12. `SELECT COUNT(*) FROM p JOIN q ON …` returned 257 rows — the
  right value, then 256 rows of `0`, constant regardless of table size.
  `SpillAgg::finalize` finalised all 256 spill partitions including the empty ones,
  and for an aggregate with **no GROUP BY** finalising an empty group set correctly
  means "zero rows in, one row out". Empty partitions are now skipped; an empty
  join still returns a single `0`, and `GROUP BY` over a join was never affected.
  Clients reading only the first row (most ORMs, for a scalar aggregate) saw the
  correct value, which is why this went unnoticed.

- **A materialising join could exhaust memory and kill the process (ESQL-39).**
  `FULL`, non-equi, derived-table and cross joins buffer their output, with no cap
  and no spilling: 8 concurrent 3-way cross joins over a 4000-row table took the
  process from 97 MB to **97 GB** RSS, after which the OS killed it — no panic and
  nothing logged. A single authenticated client could do this with one short query.
  Buffered rows are now bounded per join by `ELYRASQL_JOIN_MAX_ROWS` (default 10M)
  and across all concurrent joins by `ELYRASQL_JOIN_MAX_ROWS_TOTAL` (default 20M),
  both reserved through an RAII guard so a join that finishes, errors or unwinds
  returns its share. The per-join cap alone would not have bounded the server, since
  memory scales with concurrency. The same workload now plateaus at **5.4 GB** with
  the server healthy, and an unconstrained join fails with a message naming the
  limit rather than being killed. Streaming joins are unaffected — they never hold
  the join output.

- **A CPU-heavy query no longer makes the server unresponsive (ESQL-38).**
  Statement execution shares the async runtime's workers with the connection
  listener and every other session, so a long *synchronous* stretch — a join
  product, a sort, aggregation over materialised rows — monopolised a worker.
  With enough concurrent heavy queries the server stopped accepting connections
  entirely: measured with no query timeout configured, a fresh `SELECT 1` could
  not complete within 12 s. Those stretches now run through `block_in_place`, which
  hands the worker over and lets the runtime bring up a replacement, and the
  streaming join loops yield between driving rows. **No configuration is needed**,
  so this protects the default setup: 32 concurrent runaway queries (2× the core
  count) now leave a new connection answered in under 0.1 s. The query deadline
  from the previous entry still applies on top when configured.

- **`ELYRASQL_QUERY_TIMEOUT_MS` now actually stops a runaway statement
  (ESQL-32).** It previously wrapped execution in a wall-clock timeout, which can
  only take effect at an `.await` point — so a long stretch of synchronous CPU work
  ignored it entirely, and work already handed to a blocking thread ran to
  completion even after the client had given up. Measured before the fix: a 3-way
  cross join with a 2-second timeout gave the client nothing for 25 s and kept a
  core busy afterwards. The engine now carries a per-statement deadline and checks
  it inside its hot row loops — table scans, the nested-loop product, hash-join
  build and probe, join-chain expansion, sort-key evaluation, and **each parallel
  scan worker** (the case a wall-clock timeout can never reach). Every runaway
  shape tested (cross join, exploding equi-join with `ORDER BY`/`GROUP BY`,
  high-cardinality `GROUP BY`, expression sort over 800k rows) now aborts at the
  deadline with **zero** CPU left running, and with the timeout set the server kept
  answering new connections while 16 runaway queries were in flight. The deadline
  is armed per statement by a guard, so it is cleared on every exit path, and a
  trigger or procedure body inherits the outer statement's deadline rather than
  starting a fresh budget. `ELYRASQL_QUERY_TIMEOUT_MS` remains off by default, as in
  MySQL — with no timeout configured there is still no deadline to check
  (ESQL-38).
- **`REGEXP` compiled its pattern once per row.** Found by profiling the above: a
  `WHERE s REGEXP '...'` scan spent essentially all its time in `Regex::new`,
  recompiling the same constant pattern for every row. Compiled patterns are now
  cached (bounded, so patterns built from column values cannot grow it without
  limit), shared by `REGEXP`/`RLIKE`, `REGEXP_REPLACE` and `REGEXP_SUBSTR`. A
  `COUNT(*)` with a `REGEXP` filter over 800k rows went from **not finishing inside
  a 2-second budget to 0.12 s**.
- **`REGEXP` ignored the operand's collation (ESQL-37).** MySQL applies the
  operand's collation to `REGEXP`/`RLIKE`, and its default collation is
  case-insensitive, so `SELECT 'Hello' REGEXP 'h'` returns 1 there but returned 0
  here — silently different rows for any query relying on it. Case-sensitivity now
  follows the collation the same way comparisons already did: case-insensitive by
  default, case-sensitive for a `_bin` operand, with an inline `(?-i)` still
  overriding it. `REGEXP_REPLACE`/`REGEXP_SUBSTR` receive already-evaluated values,
  so they use MySQL's default (case-insensitive) behaviour, which is also what
  MySQL returns for `REGEXP_REPLACE('a1B2','[b]','x')` → `a1x2`. All expectations
  were taken from real MySQL 8.4 before implementing, and 12 REGEXP cases were
  added to the differential battery (now 195 cases, 0 divergences).

## [1.4.12] - 2026-07-27

Hardening release. A code audit found two denial-of-service vectors that a single
authenticated client could use to take the server down; both are fixed at the root.
The rest of the release closes the remaining unbounded-resource gaps — connections,
prepared statements and streamed parameters are now all bounded with
MySQL-compatible limits, errors and defaults — and completes inter-node encryption
by wrapping the Raft control plane in TLS. No on-disk format change.

### Added

- **TLS encryption for the Raft control plane (ESQL-31).** Leader election
  (`RequestVote`) and `AppendEntries` now run over TLS when the cluster TLS
  variables are set, completing inter-node encryption (replication was already
  covered by ESQL-30). It reuses the same `ELYRASQL_CLUSTER_TLS_CERT`/`_KEY`
  (the certificate each node presents), `ELYRASQL_CLUSTER_TLS_CA` (roots used to
  verify peers), and `ELYRASQL_CLUSTER_TLS_SERVER_NAME`. Each node **verifies**
  its peers' certificates, so a node that cannot verify a peer cannot form the
  cluster with it. The control-plane framing (`send`/`recv`), `handle_control`,
  and `append_rpc` were generalised over the transport, and peer connections are
  now a boxed TCP-or-TLS stream. Plaintext remains the default (with a warning).
  Verified end-to-end: a 3-node cluster elects a leader and replicates writes via
  Raft over TLS with the correct CA, and forms **no** cluster (no leader elected,
  all writes rejected) when peers present a certificate a wrong CA cannot verify.

- **Connection admission control (ESQL-33).** The listener accepted connections
  without limit, so a client could exhaust memory and file descriptors just by
  connecting. Concurrent connections are now bounded by
  `ELYRASQL_MAX_CONNECTIONS`, mirroring MySQL's `max_connections` **and its
  default of 151**. A surplus connection receives error **1040** (`Too many
  connections`) as its first packet — the same thing MySQL does, so clients report
  the real reason instead of a bare connection reset — and refusals are exposed as
  `elyrasql_connections_refused_total` for alerting. Slots use the same RAII
  permit pattern as prepared statements, so they are returned when a connection
  ends however it ends. `0` disables the limit.
- **A connection slot is reserved for administrators (ESQL-36).** As in MySQL, one
  connection *beyond* `ELYRASQL_MAX_CONNECTIONS` is admitted, and it is served only
  if it authenticates as an `Admin` account — so an operator can still connect to
  diagnose and `KILL` sessions on a saturated server. A non-admin that takes the
  slot is refused with **1040** *after* authenticating, deliberately reporting "too
  many connections" rather than an authentication failure, which would wrongly
  suggest bad credentials (verified: a wrong password still returns an auth error,
  not 1040). This required a decision that can only be made once the account is
  known, so `elyra-wire` gained a `post_auth_check` hook in its shim contract
  (defaulting to "allow", so other implementors are unaffected).
- **Streamed statement parameters are bounded (ESQL-35).**
  `COM_STMT_SEND_LONG_DATA` appended to a per-statement buffer that is only
  cleared by an execute, so a client that streamed data and never executed could
  grow memory without limit — side-stepping the statement cap below, since one
  statement was enough. Accumulated parameter data is now bounded by
  `ELYRASQL_MAX_ALLOWED_PACKET`; passing it releases the buffer **immediately**
  and fails the following `EXECUTE` with error **1153** (`Got a packet bigger than
  'max_allowed_packet' bytes`), after which the statement is reusable. The error
  is deliberately reported at execute time because `COM_STMT_SEND_LONG_DATA` has
  no reply in the protocol — which is also where MySQL reports it. Verified with a
  raw-protocol client: 3 MiB streamed against a 1 MiB budget left the server at
  14 MB RSS, and legitimate long data (300 KiB in three chunks) still assembles
  correctly.
- **Prepared statements are capped server-wide (ESQL-34).** A client could
  previously `COM_STMT_PREPARE` without ever closing, growing the per-connection
  statement map without limit. The number of live prepared statements is now
  bounded across all connections by `ELYRASQL_MAX_PREPARED_STMTS`, mirroring
  MySQL's `max_prepared_stmt_count` **and its default of 16382**; past the limit a
  prepare is answered with error **1461** (`Can't create more than
  max_prepared_stmt_count statements`) and the connection remains usable. The
  limit is global rather than per connection for the same reason MySQL's is: a
  per-connection cap bounds nothing while the connection count itself is unbounded
  (ESQL-33). Slots are tracked with an RAII permit, so they are returned when a
  statement is closed, when a connection ends *without* closing its statements,
  and on an unwind — a leaked global counter would otherwise eventually refuse
  every prepare server-wide. Wire behaviour differential-verified against real
  MySQL 8.4 (identical: three prepares accepted at a limit of three, then error
  1461 with SQLSTATE 42000).

### Fixed

- **Denial-of-service: `NTILE()` iterated its bucket argument.** `NTILE(N)`
  looped `N` times regardless of table size, so `NTILE(1000000000000)` on a
  10-row table pinned a CPU core **indefinitely** — and the work continued after
  the client disconnected. With one such query per core the server stopped
  answering *new* connections entirely (measured: 16 queries → 1449% CPU, a fresh
  `SELECT 1` timing out). Buckets are now assigned per row (O(rows)), which also
  matches MySQL for a bucket count larger than the row count (each row in its own
  bucket, surplus buckets empty). Distributions differential-verified against
  real MySQL 8.4 (`NTILE(3)`/`(4)`/`(7)`/`(20)`).
- **Denial-of-service: unbounded string expansion.** `REPEAT`, `SPACE`, `LPAD`
  and `RPAD` allocated whatever the arguments asked for, so `SPACE(10000000000)`
  requested 10 GB and `REPEAT('x', 200000000)` grew the process to 414 MB from a
  single query. They now return `NULL` past `ELYRASQL_MAX_ALLOWED_PACKET` (default
  64 MiB) — the same behaviour as MySQL past `max_allowed_packet`, whose default
  is also 64 MiB (verified against MySQL 8.4).

### Changed

- The string-expansion budget introduced in this same unreleased cycle is now
  named **`ELYRASQL_MAX_ALLOWED_PACKET`** (was `ELYRASQL_MAX_STRING_BYTES`). It is
  the same 64 MiB default, but it now also bounds streamed statement parameters,
  so one knob covers both — exactly as MySQL's `max_allowed_packet` does. No
  released version used the old name.
- **`ELYRASQL_QUERY_TIMEOUT_MS` is now documented accurately.** It can only
  interrupt a statement that yields; it does **not** preempt a long synchronous
  CPU loop (verified: a 2 s timeout did not stop the `NTILE` spin above). The
  previous wording implied the client was always unblocked. Treat it as a latency
  bound for I/O-waiting queries, not a CPU-DoS guard (ESQL-32).

## [1.4.11] - 2026-07-22

Robustness & cluster-security release: memory fail-safes for `IN (SELECT)` /
`DISTINCT`, and optional TLS encryption for the replication transport. No on-disk
format change.

### Added

- **TLS-encrypted replication (ESQL-30).** The primary↔replica stream (which
  carries the whole data set) can now be encrypted: set
  `ELYRASQL_CLUSTER_TLS_CERT`/`_KEY` on the primary and `ELYRASQL_CLUSTER_TLS_CA`
  on the replica. The replica **verifies** the primary's certificate (no
  accept-any mode, so it is not MITM-vulnerable), giving confidentiality + server
  authentication; combined with `ELYRASQL_CLUSTER_SECRET` this is mutual
  authentication. Plaintext remains the default (with a loud warning). The Raft
  control plane is not yet TLS-wrapped (ESQL-31).
- **Fail-safe memory bounds for `IN (SELECT ...)` and `DISTINCT` (ESQL-28).** An
  `IN (SELECT ...)` over more than `ELYRASQL_IN_SUBQUERY_MAX` rows (default
  1,000,000) or a `DISTINCT` over more than `ELYRASQL_DISTINCT_MAX` rows (default
  5,000,000) now errors with a clear message instead of buffering an unbounded set
  and risking OOM (rewrite `IN (SELECT)` as a `JOIN`/`EXISTS`).

### Testing

- Locked in **N-table left-deep join streaming** (ESQL-29) with a regression test:
  chains of two or more `INNER`/`LEFT` equi-joins feeding `ORDER BY`/`GROUP BY`
  stream through the spilling sorter/aggregator (the join output is never fully
  materialised). The remaining materialising cases (`FULL`, non-equi, derived
  table, `RIGHT`-in-a-chain) are correct, rare, and documented.

## [1.4.10] - 2026-07-22

Vector release: the HNSW index is now maintained **incrementally** and **persisted**
across restarts, so write-heavy and post-restart vector workloads no longer pay a
full graph rebuild. The on-disk cache lives in a sibling `<data>.vidx/` directory,
so the authoritative single file is unchanged.

### Added

- **Persisted HNSW vector index (ESQL-27).** The built graph is now saved to a
  sibling cache directory `<data>.vidx/`, so a restart **loads** it and reconciles
  any changes since — no cold-start rebuild from a full table scan. It is kept
  outside the authoritative single file (like `<data>.raftstate`), so it is not
  replicated, not in backups, and does not touch the global write sequence that
  gates the column cache; a missing / corrupt / wrong-version snapshot safely
  falls back to a rebuild. The snapshot is written on first build and on
  compaction (not on every write). Verified end-to-end: an index survives a server
  restart and returns correct nearest-neighbours without rebuilding.
- **Incremental HNSW vector-index maintenance (ESQL-26).** A write to a
  vector-indexed table no longer forces the next ANN query to rebuild the whole
  graph. The cached index is reconciled against storage instead: only the rows
  inserted / updated / deleted since the last reconcile are applied to the
  existing graph (new vectors inserted via `Hnsw::insert_one`, removed or
  superseded ones soft-tombstoned and filtered from results), detected by a
  content hash so all of INSERT/UPDATE/DELETE are correct. A single insert into a
  500k-row index now adds one node instead of rebuilding 500k. A full rebuild is
  reserved for the first build, a change as large as the table, or compaction when
  too many nodes are tombstoned. Verified end-to-end (insert/update/delete
  reflected in `VEC_DISTANCE` search) with recall-preserving tests. The graph is
  still memory-only (rebuilt cold on restart — ESQL-27).

## [1.4.9] - 2026-07-21

Reliability & cache-efficiency pass from a second codebase review. Also documents
several architectural gaps honestly (with tracking issues) rather than rushing
correctness-sensitive rewrites. No on-disk format change.

### Fixed

- **Lock-poison recovery.** The vector-index registry, the OLAP column cache, and
  the HNSW scratch-buffer pool now recover a poisoned lock via `into_inner()`
  instead of `.unwrap()` panicking. These guard only self-healing caches / reusable
  scratch pools, so a panic in one query no longer cascades into a whole-process
  crash on the next lock acquisition (worst case: a stale/missing cache entry that
  is rebuilt).
- The MySQL connection handler no longer panics on a TLS-capability mismatch
  (carried from 1.4.8): the one connection is dropped with a clean error.

### Changed

- **Column cache eviction is now approximate-LRU** instead of arbitrary: each
  cached table carries an atomic `last_used` tick bumped on read (no lock
  upgrade), and eviction drops the least-recently-used entries to fit the budget.

### Documented (known limitations, with tracking issues)

- Vector (HNSW) index rebuilds fully on any table write and is not persisted
  (cold start) — best for read-heavy / batch-updated embedding workloads today
  (ESQL-26 incremental maintenance, ESQL-27 persistence).
- `WHERE col IN (SELECT ...)` and `DISTINCT` collection are in-memory (no spill);
  correlated subqueries run as `O(N×M)` nested loops (ESQL-28).
- Joins of more than two tables / complex expressions use the materialising path
  (ESQL-29).
- Intra-cluster Raft/replication traffic is authenticated (cluster secret) but not
  encrypted (ESQL-30).
- Isolation: all four standard levels are accepted; `SERIALIZABLE` and snapshot are
  the two engines (snapshot is at least as strong as `READ UNCOMMITTED`/
  `READ COMMITTED`/`REPEATABLE READ`), and `@@transaction_isolation` reports
  `REPEATABLE-READ`.

## [1.4.8] - 2026-07-21

Hardening pass from an external review — safer defaults, a query timeout, bounded
memory on an edge path, and more direct tests. No on-disk format change.

### Security

- **Safe-by-default open auth.** With no accounts configured (every client would
  be `Admin`), the server now *refuses to start* when bound to a non-loopback
  address. Override by configuring accounts, binding to localhost (the default,
  so local dev is unchanged), or setting `ELYRASQL_ALLOW_OPEN_AUTH=1`.
- **Replication exposure guard.** The replication endpoint (authenticated only
  when `ELYRASQL_CLUSTER_SECRET` is set) refuses a non-loopback bind without a
  secret unless `ELYRASQL_ALLOW_OPEN_AUTH=1`; warns loudly when unauthenticated.

### Added

- **Per-query timeout** `ELYRASQL_QUERY_TIMEOUT_MS` (0 = off): a statement running
  longer returns a clean error and unblocks the client.
- **`ELYRASQL_SERIALIZABLE_MAX_RANGE`** (default 5,000,000): a `SERIALIZABLE`
  commit whose validation would materialize a larger scanned range now aborts
  fail-safe instead of risking unbounded memory.

### Changed / Fixed

- The connection handler no longer panics on a TLS-capability mismatch; the one
  connection is dropped with a clean error.
- The replica restarts with a clear, deliberate `EX_TEMPFAIL` (75) exit on a
  resync-driven re-bootstrap instead of a bare `exit(1)`.

### Testing

- Direct unit tests for the `ORDER BY` planning helpers in `exec.rs` (previously
  covered only indirectly), plus unit tests for the bind-exposure classifier.
- Benchmarks now also run on a monthly CI schedule (still non-gating).

## [1.4.7] - 2026-07-20

Performance release: sorting on a **nullable** column now uses the secondary
index in both directions (the last grid-sort gap). Adds a companion `indexnull::`
keyspace for single-column indexes; **no change to existing on-disk data**, and
indexes built before 1.4.7 keep working (rebuild to pick up the new behaviour).

### Added

- **NULL-indexed ordered walks (removes the `ASC`-on-nullable full sort).**
  Single-column B-tree indexes built on 1.4.7+ now store NULL-keyed rows under a
  companion `indexnull::` keyspace (keyed by the clustered primary key, never
  unique). An `ORDER BY <nullable col> [ASC|DESC] LIMIT` — with or without a PK
  tiebreaker — is then a complete MySQL ordering by walking the value entries and
  the NULL entries in one snapshot: NULLs first for `ASC`, last for `DESC`, each
  ordered by the primary key. This closes the previous fallback where `ASC` on a
  nullable column with few/zero NULLs degraded to a full sort (now sub-millisecond
  at scale). Index maintenance (INSERT/UPDATE/DELETE, CREATE INDEX backfill,
  TRUNCATE/DROP/RENAME) keeps the NULL entries consistent; multiple NULLs are
  still allowed in a `UNIQUE` index. Indexes built before 1.4.7, and composite
  indexes with a nullable column, use the previous handling.

- **Primary-key tiebreaker on indexed `ORDER BY ... LIMIT`.** A non-unique
  secondary index stores `(value, clustered primary key)`, so walking it also
  orders by the trailing PK. `ORDER BY <indexed col> DESC, id DESC` — the usual
  stable-pagination sort a grid emits — is now served by the index walk instead of
  a full sort (dropped from ~6 s to sub-millisecond at scale). All order terms must
  share a direction and any trailing terms must be the primary-key columns in
  order. On a nullable column a tiebreaker only stays on the fast path when the
  NULL block is not reached (e.g. `DESC` with enough non-NULL rows); otherwise it
  falls back to the sorter, since the NULL block cannot be tiebroken cheaply.

## [1.4.6] - 2026-07-20

Performance release: deep `OFFSET` on paged grids no longer reads the skipped
rows. No on-disk format change.

### Added

- **Cheap deep `OFFSET` on indexed `ORDER BY ... LIMIT`.** With no residual
  filter, the leading `OFFSET` rows are now stepped over at the index/clustered
  level **without reading their rows** (the data key is not dereferenced), so
  paging deep into a result costs index steps rather than `offset` row reads. On
  600k rows `ORDER BY revenue LIMIT 40 OFFSET 500000` dropped from ~290 ms to
  ~18 ms; reverse-PK deep offset is likewise cheap. Applies to the primary-key and
  `NOT NULL` secondary-index walks; a residual filter still reads pre-offset rows
  (they must be counted).

### Notes

- Sorting **`ASC` on a nullable column that holds (almost) no NULLs** still falls
  back to a full sort: `ASC` places NULLs first, so the walk must establish the
  NULL block before emitting the head, and confirming an empty NULL set is not
  cheap without NULLs in the index. Declare such a column `NOT NULL` to keep it on
  the fast path in both directions. Indexing NULL keys (to remove this fallback)
  is planned as a separate, carefully-tested change.

## [1.4.5] - 2026-07-20

Performance release: nullable sort columns now use the secondary index for paged
grids (top-N without a full sort). No on-disk format change.

### Added

- **Nullable columns on indexed `ORDER BY ... LIMIT`.** A `NOT NULL` index is no
  longer required: a **nullable single-column** index now serves an ordered
  `LIMIT`, with the NULL-keyed rows (which indexes omit) spliced back in as a
  block — last for `DESC`, first for `ASC`, matching MySQL's NULL ordering. The
  NULL block is fetched by a budgeted clustered scan, so the common grid default
  (`ORDER BY <col> DESC LIMIT n` on a mostly-populated column) stays a
  sub-millisecond top-N instead of a full sort. Very rare NULLs on an `ASC` walk
  fall back to the sorter (bounded by `ELYRASQL_ORDER_SCAN_BUDGET`). Composite
  indexes still require every column to be `NOT NULL`.

## [1.4.4] - 2026-07-20

Performance release: filtered paged grids (`WHERE ... ORDER BY <col> LIMIT n`) are
now served without a full sort. No on-disk format change.

### Added

- **Filtered indexed `ORDER BY ... LIMIT`.** A `WHERE` filter is now applied as a
  residual **during** the ordered index/clustered walk, so a filtered grid page
  (`WHERE ... ORDER BY <indexed col> LIMIT n`) is served without a full sort too
  (previously only unfiltered ordered `LIMIT`s were accelerated). An examine
  budget (`ELYRASQL_ORDER_SCAN_BUDGET`) caps the walk so a very selective filter
  falls back to the memory-bounded sorter (cheap — few matches) instead of
  degrading into a near-full point-read scan. On 300k rows a `WHERE active=1
  ORDER BY revenue DESC LIMIT 40` runs in ~0.5 ms.

## [1.4.3] - 2026-07-20

Performance release: ordered `LIMIT` (paged grids) no longer sorts the whole
table. No on-disk format change.

### Added

- **Indexed `ORDER BY ... LIMIT` (top-N without a full sort).** A paged, ordered
  `LIMIT` with no `WHERE` filter is now served by an ordered walk that stops after
  `OFFSET + LIMIT` rows instead of sorting the whole table:
    - `ORDER BY <primary-key prefix> DESC LIMIT n` — reverse clustered scan
      (forward/ASC was already fast).
    - `ORDER BY <indexed column(s)> ASC|DESC LIMIT n` — ordered secondary-index
      walk, when every column of that index is `NOT NULL`.
  On a 300k-row table this took the three previously-unaccelerated grid sorts from
  ~5–8 s (full sort) to well under 1 ms. Nullable sort columns, filtered ordered
  `LIMIT`s, and ordered `LIMIT`s inside a transaction fall back to the existing
  memory-bounded sorter (correct, not yet index-accelerated).

## [1.4.2] - 2026-07-17

Analytics release: percentile aggregates and `GROUP BY` on an expression — the
pieces an observability/metrics workload needs (time-bucketed p50/p95/p99). No
on-disk format change.

### Added

- **Percentile aggregates** `PERCENTILE(col, p)` / `QUANTILE(col, p)` (fraction
  `p` in 0..1) and `MEDIAN(col)`, with exact `percentile_cont` (linear-
  interpolation) semantics — for latency percentiles (p50/p95/p99) in metrics
  workloads. Composes with `WHERE`/`GROUP BY`; an empty group is `NULL`.
- **`GROUP BY` an expression**, not just a plain column — e.g. time-bucketing
  `GROUP BY DATE_FORMAT(ts, '%Y-%m-%d %H:%i:00')` or `GROUP BY status DIV 100`.
  The projection of the same expression returns the group value. (Verified
  against MySQL in the differential suite.)

### Fixed

- Computed-column type inference now reports `DIV` as an integer and the bitwise
  operators as `BIGINT UNSIGNED` (previously text), so e.g. `SELECT n DIV 5 ...
  GROUP BY n DIV 5` returns an integer column.

## [1.4.1] - 2026-07-17

Join-streaming release. Streams two-table `RIGHT JOIN` (closing ESQL-6, the last
backlog item), so all equi-join shapes are now memory-bounded. No on-disk format
change.

### Changed

- **Streaming `RIGHT JOIN`.** A two-table `RIGHT JOIN` followed by `ORDER BY` or
  `GROUP BY` now streams (rewritten to the equivalent `LEFT JOIN` with the output
  columns reordered back to the query's `(A, B)` order), so it is bounded by the
  partner hash table plus the sorter/aggregator rather than the full join size —
  joining `INNER`/`LEFT`/`RIGHT` equi-joins on the streaming path. `FULL`,
  non-equi, derived-table, and multi-join-chain `RIGHT` joins still use the
  correct materialising path.

## [1.4.0] - 2026-07-16

Search release. Completes the search chapter with faceted counts, reusing the
same engine as full-text and vector search. No on-disk format change.

### Added

- **Faceted search** via a `FACET(col[, top_n])` aggregate. It returns a JSON
  object of `{value: count}` over the matched rows (ordered by count, optional
  top-N cap), computing every facet plus the hit count in a **single pass**. As
  an ordinary aggregate it composes with `WHERE`, full-text `MATCH ... AGAINST`,
  vector filters and `GROUP BY` — the counts side of a faceted search, reusing
  the same engine as full-text and vector search. Works in the server and the
  embedded engine.

## [1.3.0] - 2026-07-16

Access-control release. Enforces individual DML privileges per table, closing the
last documented gap in the privilege model. No on-disk format change (legacy
per-table grants upgrade in place).

### Changed (security)

- **Fine-grained privilege enforcement.** The individual DML privileges `INSERT`,
  `UPDATE` and `DELETE` are now enforced separately, per target table, instead of
  a single coarse "write" tier. A user granted only `INSERT` can no longer
  `UPDATE` or `DELETE`, and `REVOKE`ing one write privilege leaves the others
  intact. Per-table grants are stored as a privilege set (legacy grants migrate
  automatically); role-inherited grants are included. Admin/open-auth connections
  are unaffected (full access), reads remain allowed at the baseline, and DDL is
  still gated at the `ADMIN` tier.

## [1.2.0] - 2026-07-15

MySQL-semantics release. Adds an automated **differential test harness** that runs
180 edge-case queries against ElyraSQL and a real MySQL 8 in CI, and fixes the
correctness divergences it surfaced. No on-disk format change from 1.1.x.

### Added

- **MySQL differential harness** (`tests/compat/differential/mysql_diff.py`) and a
  CI workflow (`mysql:8.4` service) that fail on any non-allowlisted divergence in
  rows, NULLs, or error/no-error — a permanent guard against MySQL-semantics
  regressions.
- New functions: `ISNULL`, `STRCMP`, `BIT_COUNT`, `TO_DAYS`, `INSERT`, `CONV`,
  `ORD`, `BIN`, `OCT`, `CRC32`.
- The `DIV` integer-division operator and the `!` logical-NOT prefix operator.

### Fixed (MySQL semantics)

- **NULL propagation:** arithmetic with a NULL operand (`NULL + 1`) returned an
  error → now NULL. `NOT NULL` / `!NULL` → NULL.
- **Three-valued logic:** `AND`/`OR` (`NULL AND 1` → NULL, not 0), `IN`
  (`1 IN (NULL, 2)` → NULL), and `BETWEEN` (`1 BETWEEN NULL AND 5` → NULL) now
  follow SQL three-valued logic.
- **Math domain errors** (`SQRT(-1)`, `LN(0)`, `LN(-1)`) return NULL instead of
  NaN/inf.
- **`LENGTH`** now returns the byte length (`CHAR_LENGTH` stays characters);
  `SUBSTRING(s, 0)` returns `''`.
- **`CAST` to integer** rounds instead of truncating (`CAST(3.7 AS SIGNED)` = 4);
  `UNSIGNED` wraps (`CAST(-1 AS UNSIGNED)` = 18446744073709551615); non-numeric
  text casts to its leading integer prefix (or 0).
- **Invalid dates are rejected** rather than rolled over: `CAST('2024-02-30' AS
  DATE)` → NULL (also affects date parsing generally).
- **`DATE_ADD`/date + interval** on a time-less date yields a `DATE`, not a
  `DATETIME`.
- **Integer division `DIV`** truncates toward zero; `DIV 0` → NULL.
- **Bit aggregates** `BIT_OR`/`BIT_AND`/`BIT_XOR` return `BIGINT UNSIGNED`.

### Notes

- A few divergences are intentional and documented in the harness allowlist:
  ElyraSQL is stricter about implicit string→number coercion in arithmetic and
  comparison (`0 = 'abc'` is 0, not 1), and it does not replicate MySQL's bare
  `!!x` quirk (it treats `!!x` as consistent double negation). `DECIMAL`/`TIME`
  results are sent as text (values identical).

## [1.1.3] - 2026-07-14

Security release. Completes the expression-depth denial-of-service guard first
shipped in 1.1.1, which missed two attack shapes. No on-disk format change from
1.1.x. Upgrading from 1.1.0/1.1.1/1.1.2 is strongly recommended.

### Security

- **Completed the expression-depth DoS guard from 1.1.1.** The initial guard
  estimated AST depth from a hand-picked set of operator tokens and tracked only
  open-bracket nesting, so it **missed** two shapes that still overflowed the
  worker stack and aborted the process: JSON `->`/`->>` chains
  (`x -> '$' -> '$' ...`) and token-balanced *postfix* chains
  (`x[0][0]...`, `f()()...`). The guard now treats **every** operator token the
  tokenizer can emit as depth-contributing and accumulates depth when a
  group/subscript/call closes, so all deep-AST shapes are rejected before parsing.
  A statement separator (`;`) resets the estimate so multi-statement batches of
  shallow statements aren't falsely rejected. Verified against arrow, longarrow,
  subscript, call, paren, function-nesting, arithmetic, boolean and bitwise chains
  at 300k terms (all rejected; server stays alive).

## [1.1.2] - 2026-07-14

Correctness release for integer/floating-point arithmetic. No on-disk format
change from 1.1.x.

### Fixed

- **Integer arithmetic no longer silently saturates** ([#15]). Signed 64-bit
  arithmetic was evaluated in `f64` and cast back, so a result past the `BIGINT`
  range was silently clamped (e.g. `9223372036854775807 + 1` returned
  `9223372036854775807`) — a correctness/data-integrity foot-gun for computed
  writes. Integer `+`, `-`, `*` (and unary `-`) are now computed exactly and raise
  `ERROR 1690 (22003) BIGINT value is out of range` on overflow, matching MySQL,
  in both the scalar and row (`WHERE`/`UPDATE`) paths.
- **`x % 0` now returns `NULL`** (was `0`), matching MySQL, for both `%` and
  `MOD()` — consistent with `x / 0`, which already returned `NULL`.
- **`DOUBLE` overflow now returns `NULL`** instead of `inf`/`NaN` (e.g.
  `POW(10,308) * 10`), matching MySQL's out-of-range behaviour.

## [1.1.1] - 2026-07-14

Security release. Fixes two denial-of-service issues in the same class (unbounded
recursion on hostile input → worker-stack overflow → process abort). No on-disk
format change from 1.1.0. Upgrading is strongly recommended.

### Security

- **Fixed a remote denial-of-service** (reported privately). A single query with a
  deeply-nested flat expression — e.g. `SELECT 1+1+1...` or
  `... WHERE id=1 OR id=1 OR ...` with tens of thousands of terms — built a
  left-deep AST whose depth is O(N). Evaluating it, and even *dropping* it,
  recursed O(N) frames deep and overflowed the worker thread stack, which aborted
  the **entire server process** (dropping every client at once), not just the
  offending connection. Unauthenticated in the default open-auth (dev) mode; any
  authenticated user otherwise. ElyraSQL now rejects over-deep expressions with a
  normal SQL error **before parsing** (so the pathological AST is never built —
  the parser, evaluator, and AST destructor never recurse unboundedly). The limit
  is configurable via `ELYRASQL_MAX_EXPR_DEPTH` (default 2000). Wide-but-shallow
  queries (long `IN` lists, large multi-row `INSERT`s) are unaffected.
- **Fixed a related JSON denial-of-service** found while auditing for siblings of
  the above. A deeply-nested JSON document (`[[[[...]]]]`, ~200k levels) passed to
  a JSON function such as `JSON_VALID`/`JSON_EXTRACT` recursed through the JSON
  parser (and the value's recursive destructor) and overflowed the worker stack,
  again aborting the whole process. The JSON parser now enforces a maximum nesting
  depth (200 levels, matching the on-write validator); an over-deep document is
  treated as invalid JSON instead of crashing.

## [1.1.0] - 2026-07-14

Robustness release. Adds a soak/chaos test harness and, on its first run, fixes a
real isolation bug it uncovered. No on-disk format change from 1.0.

### Fixed

- **Snapshot-consistent autocommit aggregates.** A single autocommit aggregate
  (e.g. `SELECT SUM(x) FROM t`) could, under concurrent writes, return a value
  that never existed in any consistent state — because the parallel and batched
  aggregate scan paths each opened their *own* MVCC read snapshot, so different
  parts of one aggregate observed the table at different commit points. Every
  single statement now reads through **one** pinned snapshot: the parallel
  clustered-range scans, the `COUNT(*)` fast path, and the spilling
  (`partitioned`) aggregation all share a single point-in-time view. This
  restores snapshot isolation for autocommit aggregate reads. (In-transaction
  aggregation already read the session snapshot and was unaffected.)

### Testing

- **Soak / chaos harness** (`crates/elyra-cli/tests/soak.rs`). Many concurrent
  connections run atomic transfers against a fixed-total set of accounts while a
  global bank invariant — total balance conserved, never negative — is checked
  continuously. A second test repeatedly `SIGKILL`s and restarts the server
  mid-write and re-checks the invariant after every crash-recovery, exercising
  crash consistency under sustained load. Short by default so it runs per-PR;
  env-tunable (`ELYRASQL_SOAK_SECS`/`WORKERS`/`ACCOUNTS`/`KILL_MS`) with a nightly
  workflow for long runs. This harness found the aggregate-isolation bug above on
  its first CI run.

### Notes

- Cross-engine benchmarks were re-run on the fair native-Linux environment and
  are unchanged by the isolation fix — ElyraSQL remains fastest of the three on
  every aggregation query.

## [1.0.0] - 2026-07-13

First stable release. ElyraSQL is a robust, MySQL-compatible SQL server in Rust:
a single ACID file, a broad SQL surface, vector + full-text + hybrid search, and
parallel OLAP aggregation. This release closes a wave of correctness, robustness
and compatibility work and commits to Semantic Versioning from here on. No
on-disk format change from 0.9.x (`.edb` files upgrade in place).

### Correctness fixes

- **`SELECT DISTINCT` now deduplicates.** It was previously a no-op on the base
  scan path (returned duplicate rows); it now dedups on the projected output,
  before `OFFSET`/`LIMIT`, and is collation-aware.
- **Native (binary) prepared statements** no longer desync across repeated
  `COM_STMT_PREPARE` on one connection. Root-caused to a use-after-free and a
  buffer-padding bug in the wire packet reader when a client (e.g. PDO/mysqlnd)
  pipelines commands. PDO with `EMULATE_PREPARES=false` now works.
- **Process-global catalog cache** is keyed by `(database, table)`, so multiple
  databases in one process can't serve each other's schema.
- Fixed a UTF-8 slicing panic in `UPDATE`/`DELETE` `LIMIT` stripping (found by
  the new fuzzer).

### SQL surface

- **`BIGINT UNSIGNED`** is a first-class type (`Value::UInt`): columns store and
  read values above `i64::MAX` exactly, and all bitwise operators (`&` `|` `^`
  `<<` `>>` and unary `~`) return correct 64-bit unsigned results with exact
  unsigned arithmetic.
- **`GROUP BY ... WITH ROLLUP`** — subtotal + grand-total rows, re-aggregated per
  level so `AVG`/`MIN`/`MAX` stay correct.
- **`INSERT ... SET col = val`** and **comma-style multi-table `UPDATE`** are
  accepted (rewritten to the standard forms).
- **Per-column `_bin`/`BINARY` collation** is honored in `ORDER BY`, `GROUP BY`,
  `DISTINCT` and equi-join keys (not just `WHERE`/`UNIQUE`/indexes).
- **`ENUM`/`SET` value validation** — a non-member value is rejected.
- **Qualified wildcard `alias.*`** in the projection.

### Performance / robustness

- **Streaming joins.** `INNER`/`LEFT` joins — explicit, comma, and N-table
  left-deep chains — followed by `ORDER BY` or `GROUP BY` stream the driving
  table through a spilling sorter/aggregator, so a large fact-to-dimensions join
  is bounded by group/sort state, not the full join output size.
- **Native prepared statements**: `describe_query` reports an exact result-column
  count (incl. `*` over joins) at `PREPARE`.

### Testing

- End-to-end wire integration tests (independent `mysql_async` driver),
  crash-recovery/durability tests, a committed Laravel/Eloquent + PyMySQL +
  native-PDO compatibility harness in CI, property tests (value round-trips,
  aggregation/ORDER BY invariants), and a `cargo-fuzz` target for the
  preprocessing+parse pipeline. All gated in CI.

### Notes

- Deferred (documented in [limitations](docs/limitations.md)): streaming
  `RIGHT`/`FULL`/non-equi/derived-table joins (the materialising path is correct;
  only a rare OOM risk), and pre-commit 2-phase replication.

## [0.9.9] - 2026-07-12

Wire-protocol release. ElyraSQL now owns its MySQL wire layer, which unblocked
three things a third-party dependency held back. No on-disk format change.

### First-party wire layer

- Forked `opensrv-mysql` into the in-tree **`elyra-wire`** crate (Apache-2.0,
  attribution preserved). ElyraSQL now maintains and extends its own MySQL
  wire-protocol implementation instead of depending on an unmaintained upstream.

### TLS: rustls 0.23

- Server TLS moved from rustls 0.22 to **rustls 0.23** (via `tokio-rustls`
  0.26), using the pure-Rust *ring* provider (no aws-lc/OpenSSL; static musl
  builds keep working). `rustls-webpki` is now 0.103.13, so the four RUSTSEC
  webpki advisories no longer apply. Note: rustls 0.23 requires X.509 **v3**
  certificates (all modern/CA-issued certs qualify).

### Authentication: caching_sha2_password

- Implemented **`caching_sha2_password`** (MySQL 8's default auth plugin),
  opt-in via `ELYRASQL_AUTH_PLUGIN=caching_sha2_password`. Full authentication
  runs over TLS (cleartext) or a plaintext connection (RSA-OAEP public-key
  exchange, 2048-bit *ring* key generated on first use); the recovered password
  is checked against the existing `SHA1(SHA1(pw))` digest, so no credential
  storage change and the password is never persisted in the clear. The default
  stays `mysql_native_password` (works with every client). The full
  Laravel/Eloquent suite passes authenticating with caching_sha2_password.

### Native prepared statements

- `describe_query` is now **count-complete**: it reports an exact result-column
  count (with best-effort types) at `PREPARE` for any single SELECT with an
  explicit projection, so binary (native) prepared-statement drivers read the
  result set instead of desyncing. Emulated/client-side prepares remain the
  recommended setting for the widest compatibility.

### Notes

- The `rsa` crate's Marvin timing advisory (RUSTSEC-2023-0071, no fixed release)
  is documented and scoped in `.cargo/audit.toml`: RSA runs once per connection
  in the opt-in non-TLS caching_sha2 path only; TLS or native_password avoid it.
- dependabot now pins `nom`/`mysql_common` (the vendored wire crate uses their
  current APIs).

## [0.9.8] - 2026-07-12

MySQL-compatibility release, driven by running real MySQL clients and the
**Laravel/Eloquent** stack against ElyraSQL and closing every gap that surfaced.
No on-disk format change.

### Laravel / framework support

- A full Laravel Eloquent workload runs cleanly: migrations (`Schema::create`
  with `$table->id()`, `foreignId()->constrained()`, indexes), model CRUD with
  correct `lastInsertId`, `hasMany`/`belongsTo`, eager loading, `withCount`,
  query-builder joins/aggregates/`groupBy`+`having`, `updateOrInsert`,
  transactions, and cascading deletes.
- New **[Framework Integration](https://elyracode.com/sql/server/frameworks/)**
  guide with recommended settings for Laravel, PDO/Symfony, Python (PyMySQL/
  Django/SQLAlchemy), Rust (sqlx) and Node (mysql2).
- CREATE TABLE now tolerates trailing table options (`ENGINE=`, `DEFAULT
  CHARSET`/`CHARACTER SET`, `COLLATE '...'`, `AUTO_INCREMENT=`, `ROW_FORMAT`,
  `COMMENT`, ...) so Laravel/mysqldump/ORM DDL parses.
- `ALTER TABLE ADD FOREIGN KEY`/`ADD INDEX`/`KEY`/`UNIQUE` (with backfill).
- Unsigned and extended column types (`BIGINT UNSIGNED`, `MEDIUMINT`, `DOUBLE
  PRECISION`, `TINY/MEDIUM/LONGTEXT`+`BLOB`, `NVARCHAR`, ...).
- `information_schema.columns` reports `COLLATION_NAME`, `COLUMN_COMMENT`,
  `GENERATION_EXPRESSION`, `CHARACTER_SET_NAME` (schema introspection).
- The OK packet now sets `SERVER_STATUS_IN_TRANS`, so `PDO::inTransaction()` and
  `commit`/`rollBack` behave correctly (transactions were silently
  auto-committing before). The OK packet also carries `last_insert_id`, so
  driver `lastrowid`/`getGeneratedKeys` work after `INSERT`.

### SQL surface

- Session functions `LAST_INSERT_ID()`, `ROW_COUNT()`, `FOUND_ROWS()`.
- `@@`system variables (`@@version`, `@@session.*`, `@@global.*`, `sql_mode`,
  `character_set_*`, ...); unknown ones return NULL.
- Operators: `<=>` (null-safe equal), `IS [NOT] TRUE/FALSE/UNKNOWN`, row/tuple
  `IN` (`(a,b) IN ((...),(...))`).
- Subqueries in the SELECT list (scalar, `EXISTS`), including alongside `t.*`.
- `HAVING` referencing aggregates not in the SELECT list.
- Scalar functions: `MD5`/`SHA1`/`SHA2`, `HEX`/`UNHEX`, `FORMAT`, `FIND_IN_SET`,
  `FROM_UNIXTIME`, `DAYNAME`/`MONTHNAME`, `PI`/`RADIANS`/`DEGREES`, `CHAR`,
  `TIME_TO_SEC`/`SEC_TO_TIME`, `SOUNDEX`, `REGEXP_REPLACE`/`REGEXP_SUBSTR`,
  `CONVERT()`.
- Aggregates: `STDDEV`/`STDDEV_POP`/`STDDEV_SAMP`, `VARIANCE`/`VAR_POP`/
  `VAR_SAMP`, `BIT_OR`/`BIT_AND`/`BIT_XOR`.
- Window functions: `NTILE`, `FIRST_VALUE`, `LAST_VALUE`, `NTH_VALUE`.
- `UPDATE`/`DELETE ... LIMIT n` is accepted (the row limit is not enforced).

### Known limitations

- Binary (native) prepared-statement parameter binding is not yet reliable with
  PDO/mysqlnd; use client-side/emulated prepares (`PDO::ATTR_EMULATE_PREPARES
  => true`). PyMySQL and sqlx bind client-side and are unaffected.
- Parser-level: `INSERT ... SET`, comma multi-table `UPDATE`, `GROUP BY ... WITH
  ROLLUP`, and the `<<`/`>>`/`~` bitwise operators are not parsed.

## [0.9.7] - 2026-07-12

OLAP acceleration release. No on-disk format change; fully compatible with
0.9.3–0.9.6 data files. The default behaviour is unchanged — every new
accelerator below is opt-in.

### Query performance (always on)

- **Vectorised (columnar) grouped aggregation.** `GROUP BY` on a single numeric
  column with numeric aggregates keys each group exactly in an FxHash map and
  accumulates into flat per-group `f64`/`i64` arrays, decoding only the needed
  columns — no byte-key encoding or per-row `Value` dispatch. A pushed-down
  compiled predicate filters on the same path. On native Linux (1M rows):
  `GROUP BY` top-10 93→54 ms (≈1.6× ahead of PostgreSQL), low-cardinality
  64→46 ms, filtered aggregation 53→46 ms.
- **Single-pass hybrid `GROUP BY` spill.** Aggregation now keeps groups in memory
  and spills *only the rows whose group does not fit* to disk partitions,
  instead of routing every row through disk. When the working set fits, nothing
  spills.
- **Streaming index nested-loop join.** `FROM a JOIN b ON a.k = b.<indexed>
  [WHERE …] LIMIT n` (no GROUP BY/aggregate/ORDER BY/DISTINCT) scans the driving
  table incrementally, probes the indexed partner per row, and stops as soon as
  enough rows are produced — bounded memory, early termination (e.g. `LIMIT 5`
  over 100k driving rows in ~0.5 ms).

### Opt-in accelerators

- **`ELYRASQL_SYNC`** — commit durability. `full` (default) fsyncs every commit;
  `normal` returns before the fsync and flushes in the background
  (`ELYRASQL_SYNC_INTERVAL_MS`, default 200 ms), greatly increasing small-batch
  `INSERT` throughput (~14× on single-row autocommit inserts) for a bounded
  crash-loss window. Never risks corruption; same tradeoff as MySQL
  `innodb_flush_log_at_trx_commit=2` / PostgreSQL `synchronous_commit=off`.
- **`ELYRASQL_COLUMN_CACHE_MB`** — in-memory columnar cache (default 0 = off) for
  repeated **unfiltered** aggregations: a table's numeric columns are
  materialised once and reused, skipping the scan (cached 4-aggregate scalar
  over 200k rows ~0.8 ms).
- **`ELYRASQL_ZONE_MAPS`** — data-skipping for **filtered** aggregations (default
  off): per-chunk column min/max let a `WHERE col <op> value` skip blocks that
  cannot match. Big win for data with locality (time-series, monotonic ids);
  selective filter on 500k rows ~2.2× faster.

  All three are race-free by construction: a monotonic write sequence written
  *inside every write transaction* invalidates cached state on any committed
  write (insert/update/delete, COMMIT, replication, DDL), so they never serve
  stale data. Filtered aggregations still run the predicate on every surviving
  row, so zone maps never affect correctness.

### Security / tooling

- `cargo audit` now runs in CI, with `.cargo/audit.toml` documenting each
  reviewed advisory (the rustls-webpki chain is transitive via opensrv-mysql's
  rustls 0.22 and unreachable server-side).
- Compatible dependency updates.

## [0.9.6] - 2026-07-12

OLAP performance release. No on-disk format change; fully compatible with
0.9.3–0.9.5 data files.

Headline result (native Linux, all engines on one host — see
`benchmark_analyse.md`): on 1M rows, **ElyraSQL is the fastest of ElyraSQL,
PostgreSQL 17 and MySQL 8.4 on every OLAP query** — global aggregation, low- and
high-cardinality `GROUP BY`, top-N, and filtered aggregation — and 2–5× ahead of
MySQL.

### OLAP

- **Vectorised (columnar) scalar aggregation.** Multi-aggregate queries without
  `GROUP BY` over numeric columns extract each column into a contiguous `f64`
  array per batch and aggregate with tight, SIMD-friendly loops instead of
  per-row `Value` dispatch. `SUM/AVG/MIN/MAX` over 1M rows ≈ halved.
- **Compiled filter predicate.** A `WHERE` that is a conjunction of
  `column <cmp> numeric-literal` is compiled once with pre-resolved column
  indices and evaluated with native comparisons, instead of re-resolving column
  names and walking the expression per row. Filtered aggregation on 1M rows
  dropped from ~87 ms to ~53 ms (now ahead of PostgreSQL).
- **Fast bare `COUNT(*)`.** Counts keys across parallel clustered ranges without
  decoding row values, and seeds the result directly (~24 ms → ~8 ms locally).
- **`ELYRASQL_AGG_WORKERS`** tunes aggregation parallelism (default min(cores, 4);
  aggregation is memory-bandwidth bound, so more workers can be slower).

### Tooling

- `bench/olap.py` — OLAP benchmark harness (1M-row analytical queries).
- `.github/workflows/benchmark.yml` — native-Linux CI benchmark against MySQL
  and PostgreSQL; run with `gh workflow run benchmark.yml`. This is the fair,
  representative environment (a laptop hypervisor penalises ElyraSQL's parallel,
  memory-mapped scans).
- `benchmark_analyse.md` refreshed with the native-Linux OLAP + core-SQL results.

## [0.9.5] - 2026-07-12

Performance release focused on aggregation. No on-disk format change; fully
compatible with 0.9.3/0.9.4 data files.

Headline result (200k rows, each engine measured alone on the box): ElyraSQL is
now the **fastest of the four on full-table `COUNT` and `GROUP BY`** — ahead of
MySQL 8.4, Percona 8.4 and PostgreSQL 17. See `benchmark_analyse.md`.

### Aggregation

- **Bounded table-keyspace scan for parallel-split planning.** The planner that
  splits a table for parallel aggregation was walking backwards through the
  *entire* database (every secondary-index entry and other table) to find a
  table's last row, making full-scan `COUNT`/`SUM`/`GROUP BY` scale with total
  database size rather than table size. It now bounds the probe to the table's
  own keyspace. On a 200k-row table sharing the file with another 200k table and
  two secondary indexes, `GROUP BY` dropped from ~17 ms to ~4.4 ms.
- **Aggregation parallelism capped at 4 by default** (`ELYRASQL_AGG_WORKERS`
  overrides). Full-scan aggregation is memory-bandwidth bound; beyond ~4 workers
  the coordination overhead makes it slower.
- **Allocation-light grouping.** The group-by aggregator uses an insertion-
  ordered map (one key allocation per group instead of two) and moves group
  state during parallel merges instead of cloning it — markedly faster
  high-cardinality `GROUP BY`.

### Result transfer

- **Buffered wire writes** (plain connections). The MySQL protocol writer issued
  one `write_vectored` syscall per result row against an unbuffered socket; a
  64 KiB buffer now coalesces rows, helping any query that returns many rows to
  a fast client.

### Tuning

- `ELYRASQL_AGG_WORKERS` — degree of parallelism for full-scan aggregation
  (1 = single-threaded; default min(cores, 4)).

## [0.9.4] - 2026-07-12

Performance release: a focused campaign on scan, aggregation and per-query
overhead, benchmarked head-to-head against MySQL 8.4, Percona 8.4 and
PostgreSQL 17 (see `benchmark_analyse.md`). No on-disk format change; fully
compatible with 0.9.3 data files.

Headline result (200k rows, same host/client): ElyraSQL now **beats MySQL and
Percona on full-table `COUNT` and bulk insert**, **matches PostgreSQL on
full-scan `COUNT`**, and is competitive on indexed `COUNT` and range
`ORDER BY`. Full-scan `COUNT` improved ~10x (48 ms -> ~5 ms) and
`ORDER BY pk LIMIT` ~50x (29 ms -> ~0.6 ms) versus 0.9.3.

### Query engine

- **PK-ordered `LIMIT` fast path** — `ORDER BY <pk> LIMIT n` scans in clustered
  order and stops as soon as enough rows are collected, instead of
  materialising and sorting the whole result set.
- **Projection-aware decoding** — scans materialise only the columns a query
  actually reads, skipping (without allocating) `TEXT`/`JSON` columns it never
  touches.
- **Zero-copy scanning** — full-table scans decode straight from borrowed
  storage bytes inside a single read transaction, with a reused row buffer, so
  there is no per-row copy or allocation.
- **Parallel clustered aggregation** — for integer-primary-key tables, a
  full-scan aggregate splits the keyspace into ranges aggregated in parallel.
- **Covering-index `COUNT`** — `COUNT(*)` whose filter is an equality covered by
  an index is answered by counting index entries, with no row fetch.
- **Faster `GROUP BY`** — an allocation-free group-key hot path with a fast
  (FxHash) aggregation map.

### Per-query overhead

- **Table-definition cache** — autocommit queries resolve their schema from an
  in-memory cache (epoch-invalidated on DDL) instead of reading it from storage
  every time.
- **Common-path check elimination** — materialized-view refresh checks,
  per-column mask lookups, and redundant privilege lookups are skipped entirely
  unless the corresponding feature is actually in use.

### Tooling

- `bench/compare.py` — identical portable workload across ElyraSQL, MySQL,
  Percona and PostgreSQL.
- `benchmark_analyse.md` — the 0.9.4 cross-engine comparison and analysis.

## [0.9.3] - 2026-07-10

AI-native search release: hybrid full-text + vector retrieval and in-SQL
embedding generation — the RAG/AI-app stack in one MySQL-compatible file, no
external search engine. No on-disk format change.

### Hybrid search

- **`HYBRID(text_col, 'query', vec_col, vector)`** — a first-class ranking
  primitive that fuses a **vector** (HNSW) ranking and a **full-text** ranking
  with **Reciprocal Rank Fusion** (RRF, k=60), honouring the query's structured
  `WHERE` filter:

  ```sql
  SELECT id, title, HYBRID(body, 'data privacy', embedding, ?) AS score
  FROM docs WHERE lang = 'en' ORDER BY score DESC LIMIT 10;
  ```

  The text side uses a `FULLTEXT` index when present (otherwise a scan), the
  vector side uses the HNSW index, and the fused relevance is exposed via the
  projection alias. One query, one file — no Elasticsearch/pgvector/reranker.

### In-SQL embeddings

- **`ai_embed('text')`** — calls an OpenAI-compatible `/v1/embeddings` endpoint
  (cloud, or a local Ollama/LM Studio/llama.cpp/vLLM server) and returns the
  vector, so query vectors and stored values are generated directly in SQL:

  ```sql
  SELECT id, HYBRID(body, 'privacy', embedding, ai_embed('privacy')) AS score
  FROM docs ORDER BY score DESC LIMIT 10;
  INSERT INTO docs VALUES (1, 'some text', ai_embed('some text'));
  ```

  Resolved in an async pre-pass (each unique text embedded once and cached, then
  treated as a vector literal), so all downstream vector operations are
  unchanged. Configured via `ELYRASQL_AI_EMBED_URL` / `_KEY` / `_MODEL`. HTTP via
  `ureq` + `ring`, so the static musl builds keep working. Constant arguments
  only (`ai_embed('query')`); per-row `ai_embed(column)` is future work.

## [0.9.2] - 2026-07-10

MySQL client & driver compatibility release, driven by testing real GUI tools
and a Rust `sqlx` client against ElyraSQL. No on-disk format change.

### Query engine

- **`LIKE` / `ILIKE` in `WHERE`** are now supported (they were rejected before):
  `%`/`_` wildcards, `ESCAPE`, `NOT LIKE`, case-insensitive under the default
  collation — so contains/prefix search works.
- **Numeric/string comparison coercion**: comparing a numeric column to a string
  literal (`id = '5'`, `IN ('5','6')`, `price = '10.50'`, `id > '4'`) now coerces
  per MySQL rules. This also fixes **bound parameters not matching numeric
  columns** (drivers render params as string literals).
- **Expressions over aggregates**: `ROUND(SUM(x),2)`, `SUM(a)/COUNT(*)`,
  `SUM(qty*price)`, `COALESCE(SUM(x),0)+n`, and scalar expressions over group
  columns like `UPPER(status)` — with or without `GROUP BY`.
- **Positional `ORDER BY`** (`ORDER BY 2`, `ORDER BY 1 DESC`).
- **`VERSION()`, `DATABASE()`, `USER()`, `CURRENT_USER()`, `CONNECTION_ID()`,
  `CURRENT_ROLE()`** work as scalar functions in any context (not just as an
  exact-match intercept).
- `CREATE`/`DROP DATABASE` and `SCHEMA` are accepted as no-ops (single-file
  database), so tools and migrations that issue them proceed.

### Introspection

- **`information_schema`**: added `engines`, `schemata`, `views`, `events`,
  `routines`, `triggers`; `KEY_COLUMN_USAGE` gained `POSITION_IN_UNIQUE_
  CONSTRAINT` and `REFERENCED_TABLE_SCHEMA`/`NAME`/`COLUMN_NAME` (foreign-key
  discovery). Database name unified to `elyra`.
- **`SHOW`**: `VARIABLES`, `STATUS`, `COLLATION`, `DATABASES`, `WARNINGS`,
  `TABLE STATUS`, `FUNCTION`/`PROCEDURE STATUS` (incl. the `WHERE` form), and
  `PROCESSLIST` (now handled in-engine, so it works over the prepared path too).
- `mysql.user` lists accounts (always including the built-in `root`).

### Drivers

- **Opt-in prepared-statement column description** (`ELYRASQL_STMT_DESCRIBE`,
  default off): describes a simple `SELECT`'s result columns at `PREPARE` time
  so drivers like **sqlx** resolve result columns **by name**. Off by default
  because strict `libmysqlclient`-based clients mishandle it; verified with a
  real sqlx harness that it enables by-name resolution and survives multiple
  prepares on one connection.

## [0.9.1] - 2026-07-10

MySQL client compatibility release. Real GUI tools (DBeaver, Workbench) and
drivers fire a cluster of introspection queries on connect and to populate their
schema tree; ElyraSQL now answers them, and a few everyday query forms that
errored now work. No on-disk format change.

### Session / introspection queries

- `SHOW [GLOBAL|SESSION] VARIABLES [LIKE ...]` returns a MySQL 8.0-compatible
  system-variable set (character sets, collations, timeouts,
  `max_allowed_packet`, `lower_case_table_names`, `sql_mode`, `version*`, ...)
  with `LIKE` filtering.
- `SHOW STATUS`, `SHOW COLLATION`, `SHOW DATABASES`, `SHOW WARNINGS`/`ERRORS`,
  `SHOW TABLE STATUS`, and `SHOW FUNCTION`/`PROCEDURE STATUS` (including the
  `WHERE` form, which the SQL parser rejects, handled pre-parse).

### `information_schema` virtual tables

- Added `engines`, `schemata`, `views`, `events`, `routines`, and `triggers`
  (views/routines/triggers reflect the actual stored objects). The reported
  database name is now consistently `elyra` (matching `TABLE_SCHEMA` and
  `Tables_in_elyra`).

### Query engine

- **Expressions over aggregates**: `ROUND(SUM(x), 2)`, `SUM(a)/COUNT(*)`,
  `SUM(qty*price)`, `COALESCE(SUM(x), 0) + n`, and scalar expressions over group
  columns like `UPPER(status)` — with or without `GROUP BY`, and over an empty
  input (yields `NULL`). Previously these errored.
- **Positional `ORDER BY`** (`ORDER BY 2`, `ORDER BY 1 DESC`) in both the
  aggregated and plain paths.

### Dependencies

- Applied safe in-range dependency updates; pinned crates that define the
  on-disk format / SQL parsing / SIMD API (bincode, redb, sqlparser, wide) and
  the opensrv-pinned rustls stack against breaking Dependabot bumps. Bumped the
  Alpine runtime image and GitHub Actions. The four `rustls-webpki` advisories
  are not reachable (server-only TLS, no client-cert/CRL validation) and are
  transitively pinned by `opensrv-mysql`.

## [0.9.0] - 2026-07-10

Robustness, correctness & security hardening release. A broad review of the
query engine, transaction layer, vector search, privilege model and network/
disk I/O, tightening production safety without changing the on-disk format.

### Correctness

- **Signed-zero / NaN grouping.** `GROUP BY`, `DISTINCT` and hash joins now
  canonicalize float keys, so `-0.0` and `+0.0` group together (as SQL requires)
  and all NaNs collapse to one key.
- **Total ordering.** `Value::total_cmp`'s fallback no longer compares `Debug`
  strings (which allocated per comparison and sorted `10.0` before `2.0`); it
  uses a numeric / stable per-type order.
- **Full-text stemming.** Replaced the ad-hoc suffix stripper (which mangled
  `string`→`str`, `running`→`runn`) with the **Snowball** algorithms
  (`rust-stemmers`); multilingual via `ELYRASQL_FULLTEXT_LANGUAGE` (default
  `english`; `none` disables stemming).
- **Transaction ORDER BY** now uses the disk-spilling sorter *inside*
  transactions too (via the snapshot+overlay cursor), not just in autocommit.
- **GROUP BY** consults column statistics to go straight to the spilling path
  when a large group count is predicted, avoiding a wasted in-memory pass and
  re-scan (run `ANALYZE TABLE` to benefit).

### Stability

- **JSON validator depth limit** (`MAX_JSON_DEPTH`) stops deeply nested input
  from overflowing the thread stack.
- **O(1) savepoints.** `SAVEPOINT` records an undo-log marker instead of cloning
  the whole staged write set (previously O(writes × savepoints)); `ROLLBACK TO`
  reverts only changes since the savepoint.
- **Bounded transaction buffer.** Uncommitted writes past `ELYRASQL_TXN_MAX_BYTES`
  (default 1 GiB) are rejected with an error instead of exhausting memory.
- **Single-flight vector index rebuilds.** A burst of queries after a write now
  triggers exactly one HNSW rebuild while the rest await and share it, instead
  of a thundering-herd of parallel full-table scans.
- **Temp-file hygiene.** Sort/aggregation spill files are size-guarded on read
  (a corrupt file can't trigger a giant allocation) and stale files from a
  SIGKILLed process are reclaimed at startup (only confirmed-dead PIDs).

### Security

- **Fine-grained global privileges.** `GRANT`/`REVOKE ON *.*` now add/remove
  individual privileges as a set, so revoking one privilege no longer collapses
  an admin account to read-only. `SHOW GRANTS` lists the exact set.
- **DROP USER** purges the account's global, per-table, per-column and role
  grants, so a recreated same-name user can't inherit stale privileges.
- **Constant-time password comparison** (`ct_eq`) closes a hash timing side
  channel.
- **Bounded frame/record reads.** Every length-prefixed read (cluster,
  replication, binlog, spill files) rejects oversized lengths before allocating,
  via the configurable `ELYRASQL_MAX_FRAME_MB` (default 1024 MiB), turning a
  corrupt file or malicious packet into an error instead of an OOM crash.

### Performance

- **HNSW visited-set pooling** removes an O(N) heap allocation per vector search.
- **SIMD distance kernels** (`wide::f32x8`, 8-wide) accelerate L2 / inner-product
  / cosine on the hot ANN path.
- **Cooperative yielding** (`yield_now`) in stored-procedure `WHILE`/`LOOP`/
  `REPEAT` loops keeps a long procedure from starving the async runtime.

### Known limitations (documented)

- Multi-table joins still materialize before sort/group (streaming join output
  is planned); an unanalyzed high-cardinality `GROUP BY` may still fall back with
  a second scan; internal cluster/replication traffic is authenticated
  (`ELYRASQL_CLUSTER_SECRET`) but not yet encrypted (mTLS is planned — use a
  private network/VPN meanwhile).

## [0.8.10] - 2026-07-10

Consensus hardening & security release — making the Raft write path production-
viable and strengthening password handling.

### Raft write-path throughput

- The leader holds **persistent `AppendEntries` connections** to followers
  (reused across rounds, `TCP_NODELAY`) instead of a fresh connection per round.
- The Raft log is now **append-only** (fsync only new entries; the whole log is
  no longer rewritten per write), and the leader fsyncs a round's entries once.
- Committed entries are **applied together** through the DB group commit.
- Together these lift concurrent cluster write throughput from ~60/s to ~500/s
  (16 connections) / ~800/s (32); a single sequential write stays
  fsync-latency-bound.

### Leader lease (liveness + linearizable leader reads)

- The leader renews a **lease** each round it confirms a quorum and **steps
  down** if it cannot within the lease window (below the election timeout). A
  leader partitioned from its quorum now relinquishes leadership — in-flight
  writes fail fast and a healthy majority elects a new leader — rather than
  hanging. A lease-valid leader is guaranteed to be the leader, so its local
  reads are linearizable without a quorum round-trip.

### Raft log compaction

- The replicated log no longer grows unbounded: once entries are applied and
  replicated to every member, each node discards them (keeping the snapshot
  boundary term for the consistency check); the applied state machine is the
  snapshot. Compaction advances only to the slowest member's replicated index.

### Password hardening

- New passwords must satisfy a strength policy (`ELYRASQL_PASSWORD_MIN_LEN`,
  default 8; `ELYRASQL_PASSWORD_REQUIRE_MIXED`, default on;
  `ELYRASQL_PASSWORD_POLICY=off` to disable).
- Repeated failed logins trigger a temporary **account lockout**
  (`ELYRASQL_AUTH_MAX_FAILURES`, default 10; `ELYRASQL_AUTH_LOCKOUT_SECS`,
  default 60), logged.

## [0.8.9] - 2026-07-09

Consensus release: the Raft log is now on the live cluster write path.

### Raft replicated-log write path (pre-commit / 2-phase)

- In `cluster` mode, every write is proposed through the Raft log: the leader
  appends the entry, replicates it via `AppendEntries`, **commits it once a
  quorum has durably logged it**, and only then **applies** it and acknowledges
  the client. Followers append (with the AppendEntries consistency check +
  conflicting-suffix truncation) and apply up to the leader's commit index.
- Votes use the §5.4.1 election restriction on the log, so failover is
  **no-data-loss**: an acknowledged write is on a quorum's durable log and any
  elected leader already has it. A write cannot be acknowledged without a quorum.
- New plumbing: `elyra_storage::WriteOp` + `Consensus` trait + `Db.set_consensus`
  / `apply_op_local`; the single-node write path is unchanged when no consensus
  layer is installed.
- Known limitation: a leader partitioned from its quorum blocks writes (until it
  can replicate or the client times out) rather than stepping down proactively
  (no leader lease yet).

### Verified

- 3-node cluster: writes commit via quorum and replicate; followers reject
  writes; killing the leader preserves all acknowledged writes on the new leader
  (no data loss); no commit without a quorum.

## [0.8.8] - 2026-07-09

Partitioning release.

### Partitioning

- `CREATE TABLE ... PARTITION BY RANGE|LIST|HASH (<pk column>) (...)` records a
  partitioning scheme (managed primary-key ranges), exposed in
  `information_schema.partitions`.
- `ALTER TABLE t DROP PARTITION p` / `TRUNCATE PARTITION p` cheaply delete a
  partition's rows (range/`IN` delete with index cleanup). Queries with a PK
  predicate prune automatically via clustered range scans.
- Also fixed a stale docs line: `ON UPDATE` referential actions are enforced.

### Notes / deferred

- Partitioning is **single-node** (managed PK ranges, not physical files, not
  enforced on INSERT). **Horizontal write scale-out** across nodes would require
  distributed sharding and is out of scope by design.
- **Wiring the Raft log into the live cluster write path** (leader append →
  quorum commit → apply, for pre-commit 2-phase durability) is intentionally
  *not* bundled here: it is a correctness-critical change that warrants a
  dedicated release with partition/failover testing (the tested log core landed
  in 0.8.6). Today's HA remains async replication + quorum/`--sync-strict` + the
  LSN-aware election restriction (no data loss for acknowledged writes).

## [0.8.7] - 2026-07-09

SQL-surface & usability release.

### Named windows

- `SELECT ... OVER w ... WINDOW w AS (PARTITION BY ... ORDER BY ...)`, including
  `OVER (w ...)` that inherits a named window and adds local clauses.

### Materialized-view auto-refresh

- Materialized views now **auto-refresh on read** when a base table has changed
  since the last refresh (detected via per-table write counters). This is a full
  recompute, not incremental delta maintenance.

### Notes

- `caching_sha2_password` remains unimplemented: the latest published
  `opensrv-mysql` (0.7.0, what we use) does not drive its multi-round auth
  exchange. MySQL 8 clients negotiate down to `mysql_native_password`.

## [0.8.6] - 2026-07-09

Programmability, security & consensus-foundation release.

### Materialized views

- `CREATE MATERIALIZED VIEW v AS <select>` materializes the result into a real
  table; `REFRESH MATERIALIZED VIEW v` recomputes it; `DROP MATERIALIZED VIEW v`
  removes it. Refresh is explicit (no auto-refresh).

### Per-column privileges

- `GRANT SELECT(col, ...) ON t TO u` restricts a user to reading only those
  columns of `t`; querying an ungranted column (via the projection, `SELECT *`,
  or a `WHERE`/`ORDER BY` reference) is denied. Enforced for single-base-table
  selects; a restricted table in a join/subquery is denied (deny-safe).

### Raft log core (consensus foundation)

- New unit-tested `raftlog`: an ordered persistent log with the AppendEntries
  consistency check + conflicting-suffix truncation, the quorum/current-term
  commit rule, apply-only-when-committed, and the §5.4.1 election restriction.
  Routing the live cluster write path through it (for pre-commit 2-phase
  durability) is the remaining integration step.

### Notes

- `caching_sha2_password` remains unimplemented: the MySQL-protocol library does
  not drive its multi-round auth exchange. MySQL 8 clients negotiate down to
  `mysql_native_password`.

## [0.8.5] - 2026-07-09

Planner, security, and durability release.

### Histogram-based cardinality

- `ANALYZE TABLE` builds an equi-height histogram per column (reservoir sample),
  exposed as a JSON `HISTOGRAM` in `information_schema.column_statistics`. The
  planner estimates WHERE-predicate selectivity from histograms to order joins
  by estimated (not just raw) row counts.

### Roles, per-database grants & audit log

- `CREATE ROLE` / `DROP ROLE`, `GRANT <role> TO <user>` / `REVOKE <role> FROM
  <user>`; users inherit the global and per-table grants of their roles.
- `GRANT ... ON db.*` is accepted (maps to a global grant, single database).
- `--audit-log <path>` appends one line per executed statement
  (`timestamp  conn_id  user  OK|ERR  sql`).

### LOAD DATA INFILE & auth hardening

- `LOAD DATA INFILE '<server path>' INTO TABLE t [FIELDS/LINES TERMINATED BY]
  [IGNORE n LINES] [(cols)]` bulk-loads a server-side file (ADMIN required; `\N`
  = NULL).
- Connection salts now use the OS CSPRNG. (`caching_sha2_password` is not
  implemented — the wire library lacks its multi-round exchange; MySQL 8 clients
  negotiate down to `mysql_native_password`.)

### Crash-safe cluster elections

- Election state (current term + vote) is persisted to `<data>.raftstate`, so a
  restarted node never double-votes in a term (Raft safety). Full Raft log
  replication (pre-commit 2-phase durability) remains a dedicated milestone.

## [0.8.4] - 2026-07-09

High-availability & query-planner release.

### Zero-data-loss failover (election restriction)

- Cluster leader election now enforces the **Raft election restriction**: a node
  only votes for a candidate at least as up-to-date (by LSN) as itself, so an
  elected leader holds every quorum-acknowledged write. Together with
  `--sync-strict` this makes failover no-data-loss for acknowledged writes. (The
  sync barrier still runs after the local commit; this is not a pre-commit
  2-phase protocol.)

### Dynamic cluster membership

- Add/remove cluster members at runtime with `elyrasql cluster-ctl --node
  <addr> --action add|remove --peer id@host:port`. The leader advertises the
  membership in heartbeats and followers adopt it. Add one node at a time and
  start it before adding.

### Cost-based JOIN reordering + merge join

- Explicit INNER-join chains over base tables are reordered cost-based (drive
  from the smallest relation, extend along equi-join predicates; alias-aware).
- Large INNER equi-joins whose inputs are already sorted on the join key
  (clustered primary-key scans) use a streaming merge join.

### Stored procedures: cursors & handlers

- `DECLARE ... CURSOR FOR`, `OPEN`, `FETCH ... INTO`, `CLOSE`, and
  `DECLARE {CONTINUE|EXIT} HANDLER FOR {NOT FOUND | SQLEXCEPTION | SQLSTATE '...'
  | <code>} <action>`.

## [0.8.3] - 2026-07-09

Scalability & robustness release — hardening the write path and high availability.

### Pessimistic locking

- `LOCK TABLES t READ|WRITE` / `UNLOCK TABLES` take real **blocking** table
  locks (a `WRITE` lock blocks other readers and writers; a `READ` lock blocks
  writers). Conflicting statements from other sessions block until release, or
  fail with `1205` (lock wait timeout). `LOCK IN SHARE MODE` is accepted as a
  synonym for `FOR SHARE`. Zero overhead when no explicit lock is held.

### Quorum / synchronous replication

- `--sync-replicas N` makes each commit wait for `N` replica acknowledgements;
  `--sync-strict` fails the commit-confirmation on timeout instead of silently
  degrading to asynchronous (no silent data-loss window). Per-replica ack
  tracking replaces the single high-water mark.

### Incremental replica catch-up

- A reconnecting replica streams only the **binlog delta** since its last applied
  LSN instead of re-copying the whole database, falling back to a full snapshot
  only when the binlog is disabled or the needed segments were purged. Replicas
  reconnect transparently on stream drops. The LSN counter is resumed from the
  binlog across restarts (correct binlog ordering + working catch-up).

### Write throughput

- Validated **transactional** commits are now **group-committed**: many
  concurrent transactions fold into one write transaction (one fsync) instead of
  one fsync each, while preserving first-committer-wins ordering and write-write
  conflict detection. (The single writer remains inherent to the ACID
  single-file design; there are no parallel writers or sharding.)

## [0.8.2] - 2026-07-09

High-availability & feature-completeness release.

### Automatic failover

- `cluster` mode: Raft-style leader election (terms, majority votes, heartbeats,
  step-down). The elected leader accepts writes and serves replication;
  followers are read-only and replicate from it. On leader failure a surviving
  node is automatically elected. Leader-only writes provide fencing; a majority
  quorum avoids split-brain. Data replication remains asynchronous.

### Stored procedures

- `IN`/`OUT`/`INOUT` parameters, session `@user` variables, and full control
  flow: `LOOP`, `REPEAT ... UNTIL`, labeled `LEAVE`/`ITERATE` (in addition to
  `IF`/`WHILE`).

### Full-text search

- `CREATE FULLTEXT INDEX` builds a persistent inverted index maintained on
  INSERT/UPDATE/DELETE and used to accelerate `MATCH ... AGAINST`; light English
  stemming folds regular word forms.

### Spatial

- `POINT`/`GEOMETRY` columns (WKT) with `POINT`, `ST_X`, `ST_Y`, `ST_Distance`,
  `ST_AsText`, `ST_GeomFromText`.

## [0.8.1] - 2026-07-09

Programmability release: triggers, procedural stored procedures, and full-text
search.

### Triggers

- Row-level `CREATE TRIGGER name {BEFORE|AFTER} {INSERT|UPDATE|DELETE} ON t FOR
  EACH ROW <body>` / `DROP TRIGGER`, with `NEW.col` / `OLD.col`. BEFORE bodies
  support `SET NEW.col = expr`; AFTER bodies run arbitrary DML per affected row.
  Firing is depth-guarded against runaway recursion.

### Stored procedures

- Parameters (`IN`), local variables (`DECLARE`, `SET`), and control flow
  (`IF`/`ELSEIF`/`ELSE`, `WHILE`), interpreted over the procedure body.

### Full-text search

- `MATCH(col, ...) AGAINST('terms' [IN BOOLEAN MODE])` — scan-based relevance
  scoring (natural-language OR-of-terms, or boolean `+`/`-`).

### Fixed

- The fast INSERT path now persists the `AUTO_INCREMENT` counter, so consecutive
  auto-increment inserts no longer reuse ids.

## [0.8.0] - 2026-07-09

Programmability & log-management release.

### Binary log management

- The binlog is now a directory of rotating segment files, rotating at
  `ELYRASQL_BINLOG_SEGMENT_MB` (default 128 MB).
- `SHOW BINARY LOGS` lists segments and sizes; `PURGE BINARY LOGS TO '<name>'`
  deletes older segments. `--binlog` and `binlog-replay` now take a directory.

### Stored procedures

- `CREATE [OR REPLACE] PROCEDURE name() BEGIN ...; END`, `CALL name()`, and
  `DROP PROCEDURE` — statement-list macros executed through the engine, with a
  recursion-depth guard. (Parameters, variables and control flow are not yet
  supported.)

## [0.7.0] - 2026-07-09

Durability & recovery release: point-in-time recovery, richer statistics, and
semi-synchronous replication.

### Point-in-time recovery

- Optional append-only **binlog** (`--binlog`) records every committed write-set
  with an LSN and timestamp.
- `elyrasql binlog-replay --data <f> --binlog <f> [--until-lsn N |
  --until-time-ms T]` replays onto a restored backup (or an empty file) up to a
  chosen point — exact, idempotent recovery.

### Statistics

- `ANALYZE TABLE` now collects per-column statistics (distinct-value count, null
  count, min/max), exposed via `information_schema.column_statistics`.
- The planner drives a comma cross-join from the smallest analyzed table.

### Replication

- **Semi-synchronous** mode (`--semi-sync-ms`): a commit waits for a replica to
  acknowledge before returning, degrading to asynchronous on timeout or when no
  replica is attached. Replication is now bidirectional (replicas acknowledge
  applied LSNs).

## [0.6.0] - 2026-07-09

Scale & availability release: replication, partitioned aggregation spill,
cost-based joins with statistics, and a Prometheus metrics endpoint.

### Replication & HA

- Asynchronous primary → replica replication. A primary streams LSN-tagged
  committed write-sets (`--replication-listen`); a replica bootstraps from a
  snapshot and applies the stream (`elyrasql replica`), serving read-only
  queries. Idempotent, ordered application means replicas never diverge; failover
  is manual (a replica file is a complete database).

### Aggregation

- `GROUP BY` with many distinct groups now falls back to **partitioned spill**
  aggregation (bounded memory) instead of erroring, completing the OOM-safety
  story alongside `ORDER BY` spill.

### Query planning

- Equi hash joins now cover **INNER / LEFT / RIGHT** with a cost-based build side
  (INNER builds the smaller relation; RIGHT no longer degrades to nested-loop).
- `ANALYZE TABLE` records row-count statistics, surfaced as
  `information_schema.tables.TABLE_ROWS`.

### Observability

- Prometheus/OpenMetrics endpoint (`--metrics-listen`, `GET /metrics`) exposing
  the server counters, plus a `/health` probe.

## [0.5.0] - 2026-07-09

Operations & data-model release: observability, memory-bounded sorts, per-column
collation, and scoped privileges.

### Observability

- `SHOW STATUS` / `SHOW GLOBAL STATUS` counters (uptime, connections,
  Questions/Queries, `Com_*`, Errors, Slow_queries), with `LIKE 'prefix%'`.
- `SHOW [FULL] PROCESSLIST` listing live connections and their current query.
- Slow-query log: `--slow-query-ms` / `ELYRASQL_SLOW_QUERY_MS` logs statements
  at or above the threshold with their duration.

### Memory safety

- `ORDER BY` is now memory-bounded: a top-N heap for `ORDER BY ... LIMIT`, and an
  external merge sort that spills to temp files for large sorts
  (`ELYRASQL_SORT_MAX_ROWS`).
- `GROUP BY` fails gracefully past `ELYRASQL_GROUP_MAX_GROUPS` instead of risking
  an out-of-memory crash.

### Collation

- Per-column `COLLATE ..._bin` / `BINARY` opt-in to case-sensitive behavior for
  `WHERE` comparisons, `UNIQUE`, `PRIMARY KEY` and secondary indexes (text is
  still case-insensitive by default). `ORDER BY`/`GROUP BY`/joins still use the
  default collation.

### Access control & integrity

- Per-table `GRANT`/`REVOKE` (`ON <table>`): raises a read-only account's level
  for specific tables; reads stay globally allowed. Deny-safe when a target is
  indeterminate. `SHOW GRANTS` lists global and per-table grants.
- `ON UPDATE` referential actions enforced (CASCADE / SET NULL / RESTRICT) when
  a parent's referenced key changes.

## [0.4.0] - 2026-07-09

Production-readiness release: backup, real user management, and a MySQL-style
case-insensitive default collation.

### Backup & restore

- **Hot backup** with `BACKUP TO '<path>'` (admin): copies the whole database
  from a consistent MVCC snapshot into a fresh file without blocking writers.
- **Offline** `elyrasql backup` and `elyrasql restore` CLI subcommands.
- The backup is a complete database file — start a server on it or copy it back.

### Users & access control

- Persistent accounts stored in the database file (survive restarts):
  `CREATE USER`, `DROP USER`, `ALTER USER` / `SET PASSWORD`, `GRANT`, `REVOKE`,
  `SHOW GRANTS`.
- New accounts start read-only; `GRANT` raises them, `REVOKE` lowers them.
  Privileges map to the coarse global read/write/admin levels (the object
  clause is parsed but not scoped). Passwords stored as `SHA1(SHA1(pw))`.
- Authentication consults startup bootstrap accounts plus persistent accounts;
  open dev mode applies only when no account exists.

### Collation

- **Default case-insensitive collation** for text, applied consistently across
  comparisons, `ORDER BY`, indexing, `GROUP BY`, `DISTINCT`, joins, set
  operations, and `UNIQUE`/`PRIMARY KEY`.
- **On-disk change:** text key encoding is now case-folded. Databases created
  before 0.4.0 that use text primary keys or text indexes should be reloaded.

## [0.3.0] - 2026-07-09

Data-integrity release: the constraints a production database must enforce.

### Constraints

- **UNIQUE** constraints are now enforced (previously stored but not checked).
  Column-level `UNIQUE`, table-level `UNIQUE(...)`, and `CREATE UNIQUE INDEX`
  all reject duplicates (error `1062`), including duplicates within a single
  statement; multiple `NULL`s are allowed.
- **FOREIGN KEY** constraints are enforced. INSERT/UPDATE require a matching
  parent row (primary key or unique index, error `1452`); DELETE on the parent
  applies `RESTRICT`/`NO ACTION` (block), `ON DELETE CASCADE` (delete children),
  or `ON DELETE SET NULL`.
- **CHECK** constraints (column- and table-level) are enforced on INSERT and
  UPDATE, passing on TRUE or NULL per SQL semantics.

### Transactions

- **SAVEPOINT**, **ROLLBACK TO SAVEPOINT**, and **RELEASE SAVEPOINT**.
- **SELECT ... FOR UPDATE / FOR SHARE**: optimistic row locking — a locked row
  changed by another transaction aborts the locking transaction at commit
  (lost-update prevention without blocking).

### Fixed

- Three-valued logic for comparisons: `NULL = x`, `x >= NULL`, etc. now evaluate
  to NULL (UNKNOWN) instead of false. WHERE still excludes them, CHECK passes,
  and SELECT shows NULL — matching SQL semantics.

## [0.2.1] - 2026-07-09

Performance and robustness pass, verified on Linux (1,000,000-row workloads).

### Performance

- **Bulk `INSERT` ~5-6x faster** (~33k → ~190k rows/s in a container, ~240k on
  fast-fsync storage). The 0.2.0 duplicate-key check did one storage read per
  row (each opening its own read transaction); it now:
  - detects duplicates inside the write transaction itself for plain `INSERT`
    (redb returns the previous value — no existence read), and
  - batches the existence check into a single read for `IGNORE`/`REPLACE`/
    `ON DUPLICATE KEY UPDATE`.
- **Group commit for `INSERT`**: the writer coalesces queued plain/insert jobs
  into one transaction (one fsync), falling back to per-statement application
  only when a group contains a duplicate — so concurrent write throughput is
  preserved.
- **`GROUP BY` ~3.4x faster** on low-cardinality groups (~927ms → ~273ms over
  1M rows): the group key is a compact binary encoding instead of
  `Debug`-formatting every row's key columns.
- Statement dispatch inspects only a short prefix instead of lowercasing the
  whole (possibly large) SQL text.

## [0.2.0] - 2026-07-09

A large expansion of SQL coverage on top of the 0.1.0 foundation, turning
ElyraSQL into a broadly MySQL-compatible engine.

### Queries

- Subqueries in `WHERE` and the SELECT list — uncorrelated and correlated,
  including correlated subqueries over joins (`IN`, scalar, `EXISTS`).
- Derived tables (`FROM (SELECT ...) AS t`).
- Common table expressions (`WITH`), including chained CTEs and
  `WITH RECURSIVE`.
- Window functions (`OVER`): `ROW_NUMBER`, `RANK`, `DENSE_RANK`, running and
  partition `SUM`/`COUNT`/`AVG`/`MIN`/`MAX`, `LAG`/`LEAD`, and explicit
  `ROWS`/`RANGE` frames.
- `HAVING`.
- Set operations: `UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT`.
- `FROM`-less `SELECT` (e.g. `SELECT 1`, `SELECT NOW()`).

### DML

- `INSERT ... SELECT`.
- Upserts: `REPLACE`, `INSERT IGNORE`, and `ON DUPLICATE KEY UPDATE`
  (with correct secondary-index maintenance and duplicate-key error `1062`).
- Subqueries in `UPDATE`/`DELETE` `WHERE` (uncorrelated and correlated).
- Multi-table `UPDATE` and `DELETE` (joins in mutations).

### DDL

- `CREATE TABLE ... AS SELECT`, `CREATE TABLE ... LIKE`, `TRUNCATE TABLE`.
- `CREATE VIEW` / `DROP VIEW` (including column lists and views over views).
- `ALTER TABLE ... MODIFY`/`CHANGE COLUMN`, and `ALTER COLUMN SET/DROP DEFAULT`
  and `SET/DROP NOT NULL` (with data re-coercion on type change).
- Column `DEFAULT` (constants and functions), `AUTO_INCREMENT`, and stored
  generated columns.
- `ENUM`/`SET`, `BINARY`/`VARBINARY`, and `BIT` column types.

### Functions

- Date/time: `NOW`/`CURRENT_TIMESTAMP`/`CURDATE`/`CURTIME`, `YEAR`/`MONTH`/`DAY`/
  `HOUR`/`MINUTE`/`SECOND`, `QUARTER`/`DAYOFWEEK`/`DAYOFYEAR`, `EXTRACT`,
  `DATE_ADD`/`DATE_SUB`/`TIMESTAMPADD`, `DATEDIFF`/`TIMESTAMPDIFF`, `WEEK`/
  `YEARWEEK`, `DATE_FORMAT`, `STR_TO_DATE`, `LAST_DAY`, and the
  `d + INTERVAL n UNIT` operator.
- String: `CONCAT`/`CONCAT_WS`, `UPPER`/`LOWER`, `SUBSTRING`/`SUBSTRING_INDEX`,
  `LEFT`/`RIGHT`, `TRIM` family, `REPLACE`/`REVERSE`/`REPEAT`, `LPAD`/`RPAD`,
  `INSTR`/`LOCATE`, `FIELD`/`ELT`, and `REGEXP`/`RLIKE`.
- Math, conditional (`COALESCE`/`IFNULL`/`NULLIF`/`IF`/`CASE`), `CAST`
  (including exact `DECIMAL` and `BINARY`), `UUID()`.
- JSON: `JSON_EXTRACT`/`->`/`->>`, `JSON_ARRAY`/`JSON_OBJECT`, `JSON_SET`/
  `JSON_INSERT`/`JSON_REPLACE`/`JSON_REMOVE`, `JSON_CONTAINS`/`JSON_LENGTH`/
  `JSON_KEYS`/`JSON_TYPE`/`JSON_VALID`/`JSON_QUOTE`.
- Aggregates: `GROUP_CONCAT`, conditional aggregates (`SUM(CASE ...)`),
  `COUNT(DISTINCT expr)`.
- Bitwise `&`, `|`, `^`.

### Transactions

- Write-conflict detection (first-committer-wins, MySQL error `1213`).
- Opt-in serializable isolation with read-set and scanned-range validation.

### Introspection

- `SHOW TABLES`, `SHOW COLUMNS`, `DESCRIBE`/`DESC`, `SHOW CREATE TABLE`,
  `SHOW INDEX`/`SHOW KEYS`.
- Queryable `INFORMATION_SCHEMA`: `tables`, `columns`, `statistics`,
  `key_column_usage`.

### Numerics & wire protocol

- Exact `DECIMAL` arithmetic (`+`, `-`, `*`) and exact `SUM(DECIMAL)`.
- Value-driven result column typing (computed columns report the right wire
  type; no spurious `.0`).
- `DATE`/`DATETIME`/`TIME` prepared-statement parameters decoded from the
  binary protocol.

### Fixed

- `DateTime` vs `DATE` comparison (previously always false).
- `DROP TABLE` left orphaned secondary-index entries.
- `INSERT` affected-row count included index-entry writes.

### Docs & project

- MkDocs Material documentation site, contributing guide, issue/PR templates,
  security and conduct policies, Dependabot configuration.

## [0.1.0]

Initial release: single-file ACID storage (`.edb`), MySQL wire protocol,
core CRUD with `WHERE`/`ORDER BY`/`LIMIT`, indexes, aggregation and `GROUP BY`,
joins, prepared statements, authentication and TLS, vector search (exact +
HNSW), parallel OLAP aggregation, and transactions with snapshot isolation.

[1.5.1]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.5.1
[1.5.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.5.0
[1.4.15]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.15
[1.4.14]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.14
[1.4.13]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.13
[1.4.12]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.12
[1.4.11]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.11
[1.4.10]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.10
[1.4.9]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.9
[1.4.8]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.8
[1.4.7]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.7
[1.4.6]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.6
[1.4.5]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.5
[1.4.4]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.4
[1.4.3]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.3
[1.4.2]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.2
[1.4.1]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.1
[1.4.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.4.0
[1.3.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.3.0
[1.2.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.2.0
[1.1.3]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.1.3
[1.1.2]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.1.2
[1.1.1]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.1.1
[#15]: https://github.com/kwhorne/ElyraSQL/issues/15
[1.1.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.1.0
[1.0.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v1.0.0
[0.9.9]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.9
[0.9.8]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.8
[0.9.7]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.7
[0.9.6]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.6
[0.9.5]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.5
[0.9.4]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.4
[0.9.3]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.3
[0.9.2]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.2
[0.9.1]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.1
[0.9.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.9.0
[0.8.10]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.10
[0.8.9]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.9
[0.8.8]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.8
[0.8.7]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.7
[0.8.6]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.6
[0.8.5]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.5
[0.8.4]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.4
[0.8.3]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.3
[0.8.2]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.2
[0.8.1]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.1
[0.8.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.8.0
[0.7.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.7.0
[0.6.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.6.0
[0.5.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.5.0
[0.4.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.4.0
[0.3.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.3.0
[0.2.1]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.2.1
[0.2.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.2.0
[0.1.0]: https://github.com/kwhorne/ElyraSQL/releases/tag/v0.1.0

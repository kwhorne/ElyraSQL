# Limitations

ElyraSQL 1.0 is stable and broadly MySQL-compatible. This page is an honest
inventory of what is **not** yet implemented (or differs from MySQL), so you can
judge fit before deploying.

## SQL surface

- Subqueries (`WHERE`, SELECT-list, `JOIN ... ON` and the `SET` of an
  `UPDATE`, uncorrelated **and** correlated, including over joins), derived
  tables, CTEs (`WITH`, including `WITH RECURSIVE`), `HAVING`, window
  functions over any FROM with explicit `ROWS`/`RANGE` frames, set operations, and
  `FROM`-less `SELECT` are supported. A correlated subquery in a `JOIN ...
  ON` runs once per joined row pair, and a `LATERAL` derived table once for
  each distinct set of the values it reads from the tables before it, its
  results held in memory; it cannot read a table outside the parentheses of
  the join it is in. As in MySQL, a write may not read its
  own table in a subquery (1093, or 1443 through a view) except through a
  derived table or CTE.
- Stored procedures support `IN`/`OUT`/`INOUT` parameters, session `@user`
  variables (`SET @x = ...`), local variables (`DECLARE`, `SET`, `SELECT ...
  INTO a, @b`, where no row raises `NOT FOUND` for a handler), and control
  flow: `IF`/`ELSEIF`/`ELSE`, `CASE`, `WHILE`, `LOOP`, `REPEAT ... UNTIL`,
  with labeled `LEAVE`/`ITERATE`. `OUT`/`INOUT` arguments must be `@user`
  variables (written back on return). Variables and parameters have their
  declared type since 1.13.39 (see
  [MySQL compatibility](mysql-compatibility.md#types-of-local-variables-and-parameters)).
  **Cursors** (`DECLARE ...
  CURSOR FOR`, `OPEN`, `FETCH ... INTO`, `CLOSE`), **condition handlers**
  (`DECLARE {CONTINUE|EXIT} HANDLER FOR ...`), and `SIGNAL`, `RESIGNAL` and
  `GET DIAGNOSTICS` are supported (see
  [MySQL compatibility](mysql-compatibility.md#signal-and-handlers)).
  Statements may be nested 64 deep. **Stored functions** (`CREATE FUNCTION`)
  are supported since 1.13.39 (see
  [MySQL compatibility](mysql-compatibility.md#stored-functions)); aggregate
  and loadable ones are refused. **`OPEN` buffers
  the cursor's full result set in memory** (it is not a streaming server-side
  cursor), so cursors are intended for the modest result sets typical of
  procedural logic, not for iterating huge tables. **`CALL` returns every
  `SELECT` the procedure runs as its own result set**, then its status, as
  MySQL does (text and binary protocol; a client must accept multiple result
  sets, as every current driver does). Each result set is read when its
  `SELECT` runs and held in memory until the `CALL` ends, so -- as with
  cursors -- a procedure is not the way to stream a huge table.
- Row-level triggers are supported: `CREATE TRIGGER name {BEFORE|AFTER}
  {INSERT|UPDATE|DELETE} ON t FOR EACH ROW <body>`, with `NEW.col`/`OLD.col`.
  A body is a stored procedure's: a statement or a block with variables,
  control flow, handlers, `SIGNAL`, queries and DML, and a BEFORE trigger's
  may set `NEW.col`. A trigger may read a table that a statement around it
  uses, and not write it (1442). Triggers that fire triggers nest at most 32
  deep. A trigger that fails undoes the statement that fired it, and what the
  triggers before it wrote. A table whose triggers run SQL is written one row
  at a time. Triggers fire on INSERT, UPDATE and DELETE, multi-table
  UPDATE and DELETE, REPLACE (the DELETE triggers for the rows it replaces)
  and ON DUPLICATE KEY UPDATE included. `FOLLOWS` and `PRECEDES` give their
  order since 1.13.42.
- **Views** can be written through since 1.14.2 when they read one table (see
  [DDL](sql/ddl.md#writing-through-a-view)). A join view cannot (1235, where
  MySQL writes one of its tables), nor can a view in a multi-table `UPDATE` or
  `DELETE` (1288). A `CHECK OPTION` whose `WHERE` has a subquery that reads the
  row's own columns refuses `INSERT` and `UPDATE` (1235), and so does a session
  whose temporary table hides the view's table.
- **Materialized views**: `CREATE MATERIALIZED VIEW v AS <select>` stores the
  result as a real table; `REFRESH MATERIALIZED VIEW v` recomputes it; `DROP
  MATERIALIZED VIEW v` removes it. Views **auto-refresh on read** when a base
  table has changed since the last refresh (detected via per-table write
  counters); this is a full recompute, not incremental delta maintenance. The
  refresh runs with the server's own authority, whoever's query found the view
  stale, so any account that may read the view reads it current. A read-only
  transaction, a replica and a cluster follower read it as last refreshed.
  Creating and refreshing one takes `WRITE` (an account created with `CREATE
  USER` also needs the `CREATE` privilege to create one), and the caller must
  be allowed to read everything the view's query reads, column grants and
  views included; dropping one is the `DROP TABLE` it amounts to (`ADMIN`).
- **Named windows** are supported: `... OVER w ... WINDOW w AS (PARTITION BY ...
  ORDER BY ...)`, including `OVER (w ...)` inheriting a named window.
- `RANGE` frames with a number or an `INTERVAL`, and `GROUPS` frames (which
  MySQL refuses), are supported. Other gaps include scheduled
  events.
- **A correlated subquery inside an aggregate** of the select list is
  supported since 1.14.2: `SUM(CASE WHEN EXISTS (SELECT ... WHERE s.k = t.k)
  THEN 1 ELSE 0 END)`, over one table or a join. It runs once for each row,
  where an uncorrelated one runs once; where the correlation is only a lookup,
  a join is faster. Beside the aggregates, or in an aggregate that only
  `HAVING` or `ORDER BY` has, it is refused while the statement is planned
  (1235), so an empty table and a full one answer the same way.
- `INSERT ... SET col = val, ...` (MySQL shorthand) is supported — it is
  rewritten to `INSERT ... (cols) VALUES (...)` before parsing, including
  `ON DUPLICATE KEY UPDATE` and a row alias (`SET a = 1 AS new`).
- Comma-style multi-table `UPDATE t1, t2 SET ... WHERE ...` is supported — it is
  rewritten to `UPDATE t1 CROSS JOIN t2 SET ... WHERE ...` (the WHERE supplies
  the join condition) before parsing. The tables need no primary key (since
  1.13.42).
- Index hints are taken and change no plan, and so is `STRAIGHT_JOIN`: the
  server chooses the join order. See [statement
  forms](mysql-compatibility.md#statement-forms).
- `GROUP BY ... WITH ROLLUP` is supported: it adds a subtotal row for each
  grouping prefix and a grand-total row (dropped group columns are NULL --
  everywhere in the projection, so `CONCAT(region, '!')` is NULL on the
  subtotal row too, and however the column is spelled: `g`, `t.g`, a `*`),
  re-aggregating base rows per level so `AVG`/`MIN`/`MAX` stay correct. `GROUPING(col, ...)` tells a subtotal row from a group whose
  key is genuinely NULL, with MySQL's bit layout (leftmost argument most
  significant), and may appear in the projection, `HAVING` and `ORDER BY`.
  The rows are sorted by the groups, NULL first, and each subtotal follows its
  own group (since 1.13.46; before, the subtotals came after all the
  groups). `ORDER BY`/`LIMIT` apply to that. A constant that is grouped by its
  position or its alias is NULL on the grand total.
- All the bitwise operators are supported: `&`, `|`, `^`, `<<`, `>>`, and unary
  `~`. They compute on 64-bit **unsigned** integers and return `BIGINT UNSIGNED`
  (`Value::UInt`), matching MySQL exactly — e.g. `~5` is `18446744073709551610`
  and `1 << 63` is `9223372036854775808`. Unsigned integer arithmetic (`+`,
  `-`, `*`, `%`) on such values is also exact. Between two binary
  strings `&`, `|` and `^` work on their bytes, as `~`, `<<` and `>>` of one do
  (since 1.13.43).
- Supported beyond the basics: multi-table `UPDATE`/`DELETE` via `JOIN`,
  `INSERT ... SELECT`, `CREATE TABLE ... AS SELECT`, `COUNT(DISTINCT a, ...)`,
  `UNION ALL`/`INTERSECT`/`EXCEPT`, `WITH RECURSIVE`, row/tuple `IN` and
  comparisons, window functions (all of MySQL's, incl. `PERCENT_RANK`,
  `CUME_DIST` and `NTILE`),
  the `<=>` null-safe operator, `IS [NOT] TRUE/FALSE/UNKNOWN`,
  `LAST_INSERT_ID()`/`ROW_COUNT()`, `@@`system variables, `CONVERT()`,
  `MD5`/`SHA*`/`SOUNDEX`/`REGEXP_REPLACE`, and statistical/bitwise aggregates.
  The functions MySQL 8.4 has and ElyraSQL lacks are listed in [MySQL
  compatibility](mysql-compatibility.md).
- Joins in parentheses are supported on either side of a join (`FROM (a
  JOIN b ON ...) LEFT JOIN c ON ...`, as mysqldump writes a view's
  definition, and `a LEFT JOIN (b JOIN c ON ...) ON ...`). One that changes
  the result when flattened -- an outer join around or inside it -- is joined
  on its own first.

## Constraints & integrity

- Enforced: `PRIMARY KEY`, `UNIQUE`, `NOT NULL`, `CHECK`, and `FOREIGN KEY`.
- Foreign keys reference a primary key or unique index, of the same type as
  the columns that refer to it (checked where the key is defined since
  1.13.46; `restrict_fk_on_non_standard_key` is always 1); both `ON DELETE` and
  `ON UPDATE` `RESTRICT`/`NO ACTION`/`CASCADE`/`SET NULL` are enforced. As in
  MySQL, a foreign key uses an index that starts with its columns, and gets an
  index of its own only when none does.
- Index definitions are accepted as MySQL writes them -- `USING BTREE` /
  `USING HASH`, `ASC` / `DESC` key parts, prefix lengths, `COMMENT`,
  `VISIBLE` / `INVISIBLE`, `KEY_BLOCK_SIZE`, and `ALGORITHM` / `LOCK` -- but
  every index is a full-value B-tree read in either direction. The direction,
  prefix length, comment and visibility are kept and shown by `SHOW CREATE
  TABLE` and `SHOW INDEX` (since 1.13.43), and change nothing else:
  an `INVISIBLE` index is used, and a `UNIQUE KEY (s(3))` compares whole
  values, where MySQL compares the first three characters. The type is not
  kept.
- An index over an expression (`KEY k ((a + 1))`) is refused with 1235. Index
  a generated column instead.
- `ALTER TABLE` cannot drop a column of the primary key unless it drops the key
  too (`DROP PRIMARY KEY, DROP COLUMN id`, since 1.14.2), and `INVISIBLE`
  columns are refused. `CHECK ... [NOT] ENFORCED` is kept since 1.14.2; a
  version before it that opens the file enforces every `CHECK`.
- `DROP PRIMARY KEY` and `ADD PRIMARY KEY`, alone or both, write the rows anew
  in batches, whatever the table's size. Beside other clauses, in an open
  transaction or on a table with an embedding index they are one transaction,
  which `ELYRASQL_TXN_MAX_BYTES` limits. So is `CREATE TABLE ... SELECT` with
  keys.
- `ALTER TABLE ... FIRST | AFTER c` rewrites the table's rows, in one
  transaction: a table larger than `ELYRASQL_TXN_MAX_BYTES`, or with more than
  `ELYRASQL_SERIALIZABLE_MAX_RANGE` rows (5 million), is refused and left as it
  was.
- A `DEFAULT` expression that reads another column (`DEFAULT (a + 1)`) is
  accepted, but an `INSERT` that needs it is 1054.
- `CHECK` constraint names are unique in their table, in MySQL in the database.
- Multi-level `ON DELETE` cascades are supported, including self-referencing
  hierarchies. Delete cascades run to a fixed point with cycle detection and a
  depth guard. `ON UPDATE` cascades are currently single-level, and deferred
  constraint checking is not yet supported.
- `INSERT IGNORE` and `UPDATE IGNORE` downgrade errors as MySQL does: a row
  that breaks a key, a foreign key or a `CHECK` is skipped, and a value its
  column cannot hold is stored as the nearest one it can (the implicit default
  for NULL in a NOT NULL column, the bound of an integer range, a truncated
  string, `''` for an unknown `ENUM` member), each with MySQL's warning
  (1062, 1264, 1048, 3819, 1265). A row a foreign key refuses is
  skipped without MySQL's warning 1452, and the warnings of one row come in
  the order ElyraSQL checks them (values, then widths and lengths, then
  CHECKs), where MySQL raises them column by column.
- Warnings (since 1.13.34; see [MySQL compatibility](mysql-compatibility.md#warnings))
  are raised where ElyraSQL already did what MySQL warns about, but not
  everywhere MySQL raises one. Not yet: 1292 for a string read as a number
  by an aggregate (`SUM(varchar_col)`) or by `MAKEDATE`/`FROM_DAYS`; a
  warning of a function of constants (`d = DATE('garbage')`) is raised for
  each row whose other operand is not NULL, where MySQL raises it once; a
  constant MySQL converts before it reads a row is read here with the rows,
  so over rows whose column is NULL a strict `UPDATE t SET ... WHERE
  int_col = '1x'` runs here where MySQL refuses it; a date column compared
  with a constant
  expression that is no date (`d = CONCAT('gar', 'bage')`) or with `BETWEEN
  'x' AND ...` warns without MySQL's 1525 or its per-row text; note 1265 for
  a datetime's time cut off by a DATE column; 1690 for `CAST(-1e20 AS
  SIGNED)`; a date with a zero month or day kept as it is without
  `NO_ZERO_IN_DATE` (ElyraSQL stores the zero date, with 1265), and
  1007/1305/1360 for `CREATE DATABASE IF NOT EXISTS` and `DROP
  PROCEDURE|FUNCTION|TRIGGER IF EXISTS`. An UPDATE's warnings name the row
  by its place among the rows it matched; MySQL counts the rows it read.
- An ALTER TABLE that MySQL runs by copying the table (a column's type
  changed, such as `INT` to `BIGINT`) reports its rows there as affected and
  in `Records:`; ElyraSQL reports 0 for every ALTER TABLE.
- A foreign key declared without a name in an early version keeps the name it
  got then, `fk_<table>_<n>`; it is `<table>_ibfk_<n>` now, as in MySQL.

## Query planning

- Range scans and index nested-loop joins are **single-column**; composite
  ranges fall back to a scan.
- Equi joins (INNER/LEFT/RIGHT) use a hash join with a cost-based build side
  (the smaller relation for INNER; an index nested-loop join when the driving
  side is small and the partner is indexed). Large INNER equi-joins whose inputs
  are already sorted on the join key (e.g. clustered primary-key scans) use a
  streaming **merge join** (no hash table, ordered output). Non-equi joins pair
  every row and apply the `ON` condition per pair, streamed (see below); `FULL`
  joins use a materialising nested loop.
- Explicit **INNER-join chains over base tables are reordered cost-based**: the
  planner drives from the smallest relation and always extends along an
  equi-join predicate, keeping intermediate results small. Reordering is
  alias-aware and applies only when every join is a single equi-connector;
  outer joins, non-equi/multi-condition ON, and derived tables keep the
  written order.
- `ANALYZE TABLE` records row-count and per-column statistics (NDV, null count,
  min/max, and an **equi-height histogram** built from a reservoir sample),
  surfaced as `information_schema.tables.TABLE_ROWS` and
  `information_schema.column_statistics` (MySQL's `SCHEMA_NAME`, `TABLE_NAME`,
  `COLUMN_NAME` and a JSON `HISTOGRAM`, plus `NDV`, `NULLS`, `MIN_VALUE` and
  `MAX_VALUE`). The
  planner estimates WHERE-predicate selectivity from the histograms to order
  comma cross-joins by estimated (not just raw) row counts, reorders explicit
  INNER-join chains cost-based, and picks hash-join build sides by live size.
  Multi-column/correlated histograms are not modelled.
- **Indexed `ORDER BY ... LIMIT` (top-N without a sort).** With no `WHERE`
  filter, an ordered `LIMIT` is served by an ordered index/clustered walk that
  stops after `OFFSET + LIMIT` rows — no full scan, no sort:
    - `ORDER BY <primary-key prefix> ASC|DESC LIMIT n` walks the clustered
      keyspace forward (ASC) or backward (DESC).
    - `ORDER BY <indexed column(s)> ASC|DESC LIMIT n` walks a secondary index in
      key order and follows each entry to its row. A `COLLATE` override or an
      expression key skips it. A **composite** index must have every column
      `NOT NULL` (indexes omit NULL tuples, so a NULL in any key column would drop
      a row from the walk).
    - A **primary-key tiebreaker** stays on the fast path: since a non-unique
      secondary index stores `(value, clustered pk)`, `ORDER BY <indexed col>
      [DESC], id [DESC]` (a grid's stable-sort tiebreaker) walks the index
      directly. All terms must share a direction and any trailing terms must be
      the primary-key columns in order.
    - A **nullable single-column** index is fully supported in **both directions**
      (including with a PK tiebreaker). Single-column indexes built on 1.4.7+ store
      NULL-keyed rows under a companion `indexnull::` keyspace, so the ordered walk
      is a complete MySQL ordering — NULLs first for `ASC`, last for `DESC`, each
      ordered by the clustered PK — with no data scan and no fallback. (Indexes
      built before 1.4.7 use the older NULL scan / sorter fallback until rebuilt;
      a **composite** index still requires every column to be `NOT NULL`.) The NULL block is fetched by
      a budgeted clustered scan; if NULLs are so rare that the budget
      (`ELYRASQL_ORDER_SCAN_BUDGET`) is exhausted before the block is known
      (mainly an `ASC` concern), it falls back to the sorter below.
    - A `WHERE` filter is applied as a residual **during** the ordered walk, so a
      filtered grid page (`WHERE ... ORDER BY <col> LIMIT n`) is still served
      without a full sort. To stay safe when the filter is very selective, the
      walk is capped by the same examine budget; if it cannot fill `n` rows within
      budget it falls back to the sorter below (a selective filter has few matches,
      so that sort is cheap).
    - **Deep `OFFSET`** on the fast path (no residual filter) steps over the
      leading `OFFSET` rows at the index/clustered level **without reading their
      rows**, so paging deep into a result stays cheap (index steps, not row
      reads). With a residual filter the pre-offset rows must still be read to be
      counted.
    - An ordered `LIMIT` **inside a transaction** falls back to the sorter below
      (correct, not yet index-accelerated).
    - **`UPDATE` and `DELETE ... ORDER BY ... LIMIT n`** walk an index the same
      way since 1.13.46, in a transaction too, where they read the
      whole table. A composite index also serves an order by its later columns
      when the `WHERE` holds the first ones to constants (`WHERE user_id = 5
      ORDER BY created LIMIT 10` by `(user_id, created)`), and a range of the
      order's first column bounds the walk. Of rows equal by the order those
      first by primary key are taken, for `DESC` too, as before; MySQL, where
      it walks the index backwards, takes the last. The whole table is still
      read for an order in both directions or by an expression, by a composite
      index with a nullable column, for a `WHERE` with a stored function,
      `RAND()` or a correlated subquery, and when the walk passes
      `ELYRASQL_ORDER_SCAN_BUDGET` rows without finding `n`.
- **Single-table** `ORDER BY` (the fallback) is memory-bounded: `ORDER BY ...
  LIMIT` uses a top-N heap and large unbounded sorts spill sorted runs to temp
  files (external merge sort, `ELYRASQL_SORT_MAX_ROWS`). This spilling path now
  runs **inside
  transactions too** (streaming the snapshot+overlay via the session cursor), not
  just in autocommit. `GROUP BY` with many distinct groups uses **partitioned
  spill** aggregation (rows routed to partitions by group-key hash, spilled to
  temp files); when column statistics predict a large group count the planner
  goes straight to the spilling path instead of running the in-memory pass,
  hitting the cap, and re-scanning (which previously cost two full scans). A
  single skewed partition past `ELYRASQL_GROUP_MAX_GROUPS` still errors. When a
  table has **no statistics** (never `ANALYZE`d) and turns out to have a huge
  group count, the in-memory pass can still overflow and fall back to the
  spilling path, costing a second scan; running `ANALYZE TABLE` avoids this.
  Spill files are read back with a size-guarded length prefix, so a corrupt
  temp file is rejected rather than triggering a giant allocation, and stale
  spill files left by a killed process (SIGKILL) are reclaimed at startup (only
  files owned by confirmed-dead PIDs are removed).
- **Join + `GROUP BY` on an indexed partner streams**: for the common shape
  `FROM driving JOIN partner ON driving.k = partner.<pk|indexed> [WHERE]
  GROUP BY ...` (INNER or LEFT), the driving table is scanned incrementally, the
  partner is probed by index, and joined rows feed the spilling aggregator
  directly -- so a large fact-to-dimension join with grouping is bounded by the
  group state (which spills), not the join output size. Also streamed: the same
  join shape with `LIMIT` and no grouping (early-stop index nested-loop).
- **Left-deep `JOIN` chains stream** (two or more tables): each partner is built
  into a hash table and the driving table is scanned incrementally; joined rows
  feed straight into the spilling sorter (`ORDER BY`, top-N heap / external merge)
  or the spilling aggregator (`GROUP BY`). The join output is never fully
  materialised, so a large fact-to-dimensions join with sorting or grouping is
  bounded by the partner hash tables plus the sorter/aggregator, not
  `|driving| x fanout`. INNER, LEFT and RIGHT are supported (autocommit only). A
  two-table `RIGHT JOIN` streams by rewriting it to the equivalent `LEFT JOIN`
  with the output columns reordered back to the query's order.
- **INNER comma joins stream too**: `FROM a, b, c WHERE a.k = b.k AND b.j = c.j`
  is normalised to an explicit `JOIN` chain (using the WHERE equi-predicates as
  `ON`), so it gets the same cost-based reordering and streaming as explicit
  joins when every table is connected by an equi-predicate.
- **Non-equi joins stream, but cost `O(n x m)`**: `ON a.id < b.id`, a `BETWEEN`
  band join, or any `ON` with no equality to hash on now pairs every row and
  applies the condition per pair, streamed into the spilling sorter/aggregator.
  Memory is flat (a 20,000-row three-way `ON a.id < b.id` keeps the server at its
  34 MB idle footprint), but the work is quadratic or worse and the join row
  ceilings no longer bound it -- bound the *time* instead with
  `ELYRASQL_QUERY_TIMEOUT_MS`, or stop one with `KILL QUERY`: both interrupt such
  a join promptly and leave the session usable. When the `ON` mixes an equality with other conditions
  (`ON a.k = b.k AND a.x > b.x`) the equality is still hashed and the rest is
  applied as a residual, so that shape stays `O(n+m)`. There is no index-driven
  inequality (band) join yet, which is where MySQL wins these outright.
- **Remaining materialising joins**: `FULL` joins, derived-table joins, `RIGHT`
  joins that are part of a multi-table chain (rather than a single two-table
  `RIGHT JOIN`), and any join whose output is neither aggregated nor ordered
  (a plain projection has no streaming consumer to feed) still build the full
  join result (correct, but not memory-bounded on very large such joins; the
  `ELYRASQL_JOIN_MAX_ROWS`/`_BYTES` ceilings apply there). `FULL` needs
  unmatched-build-side tracking; a derived table is materialised first. These
  shapes are rare and the materialising path is correct. Left-deep chains of more
  than two tables *do* stream; a join expression the chain builder cannot analyse
  takes the materialising `join_select` path.
- **`WHERE col IN (SELECT ...)` collection is in-memory**: the subquery's value
  list is buffered in RAM. To stay fail-safe rather than OOM, an `IN (SELECT ...)`
  over more than `ELYRASQL_IN_SUBQUERY_MAX` rows (default 1,000,000) errors with a
  clear message (rewrite it as a `JOIN`/`EXISTS`). `SELECT DISTINCT` does spill:
  it keeps up to `ELYRASQL_DISTINCT_MAX` distinct rows in its in-memory fast path
  (default 5,000,000), then switches to external sorting. A narrow correlated
  `EXISTS`/`NOT EXISTS` shape is decorrelated into one-time key membership: one
  plain outer table, a top-level `AND` conjunct, one plain inner table, and one
  type- and collation-compatible column equality. NULL keys retain SQL
  semi/anti-join semantics. Other correlated shapes execute as a nested loop
  (re-run per driving row, `O(N×M)`).
- Uncommitted transaction writes are buffered in memory (not spilled to disk)
  until `COMMIT`/`ROLLBACK`. To keep this bounded, a transaction that stages more
  than `ELYRASQL_TXN_MAX_BYTES` (default 1 GiB) of writes has its next write
  rejected with an error rather than exhausting server memory. `SAVEPOINT` is
  cheap: it records an undo-log marker (O(1)) rather than copying the staged
  write set, and `ROLLBACK TO` reverts only the changes made since the savepoint
  (`reads`/locked rows are kept, which only makes commit-time validation more
  conservative, never incorrect).
- Spilled `GROUP BY` output is ordered per partition (add `ORDER BY` for a
  defined order).

## Partitioning

- `CREATE TABLE ... PARTITION BY {RANGE | LIST} [COLUMNS] (...) (...)` and `HASH
  (...)`, over a column or an expression (`TO_DAYS(d)`), records a
  partitioning scheme, exposed in
  `information_schema.partitions` (one row per partition, in MySQL's columns)
  and written back by `SHOW CREATE TABLE`. Partitions are **managed primary-key ranges**
  (metadata over the clustered PK), not physically separate files:
  `ALTER TABLE t DROP PARTITION p` / `TRUNCATE PARTITION {p | ALL}` delete a
  partition's rows (a range/`IN` delete, with index cleanup), and queries with a
  PK predicate prune automatically via clustered range scans. This is single-node (partitioning does **not** shard
  writes across nodes — horizontal write scale-out would require distributed
  sharding, which is out of scope by design).
- A row that belongs to no partition is refused with 1526 since 1.14.2
  (`IGNORE` leaves it out with a warning), and a primary or unique key without
  all partitioning columns with 1503. A table from before may have both: it is
  read as it is, and an `UPDATE` may leave such a row where it is.
- Partitions of a table partitioned by several columns can be selected, emptied
  and dropped since 1.14.2. Those of a table that a version before
  1.13.42 created with a bound that is no plain number, a date for
  example, cannot: that version did not keep the bound. Partition the table
  again with `ALTER TABLE ... PARTITION BY` (since 1.14.2).
- `ALTER TABLE ... PARTITION BY`, `REMOVE PARTITIONING`, and `ADD`,
  `REORGANIZE`, `COALESCE`, `REBUILD`, `ANALYZE`, `CHECK`, `OPTIMIZE` and
  `REPAIR PARTITION` work since 1.14.2, as the only clause of the statement.
  None moves a row; the maintenance ones look at the whole table. A
  `REORGANIZE` of `LIST` partitions that leaves out a value rows have is
  refused with 1526, where MySQL deletes those rows.
- `KEY` partitioning is refused, and `EXCHANGE PARTITION` is not read (1064).
  Subpartitions are accepted and not kept. A row for which a `HASH` expression is
  NULL is in the partition MySQL has it in since 1.13.46; it was in
  `p0`.

## Transactions & locking

- **Snapshot** isolation (default, first-committer-wins) and **serializable**
  isolation (opt-in), both optimistic (validate-on-commit; conflicts abort with
  error `1213` rather than blocking). Serializable validates every range the
  transaction scanned by re-reading it at commit, so commit cost scales with the
  read set; a single scanned range over `ELYRASQL_SERIALIZABLE_MAX_RANGE` rows
  (default 5,000,000) aborts the commit (fail-safe against unbounded memory)
  rather than materializing without limit.
- `SAVEPOINT` / `ROLLBACK TO SAVEPOINT` / `RELEASE SAVEPOINT` are supported.
- `SET GLOBAL` values last until the server stops and hold on one node;
  `SET PERSIST` is refused. See [system
  variables](mysql-compatibility.md#differences-and-gaps).
- `SELECT ... FOR UPDATE` / `FOR SHARE` provide **optimistic** row locking: a
  locked row that another transaction changes aborts your commit. Row locking is
  applied to single-table locking selects.
- In `cluster` mode a transaction that wrote nothing -- serializable, or with
  rows it locked -- is checked on the node it ran on, against what that node
  has applied, without a Raft round; it commits on a follower too.
- **Pessimistic table locking** is also available, as in MySQL:
  `LOCK TABLES t READ|WRITE` / `UNLOCK TABLES` and `FLUSH TABLES WITH READ
  LOCK`. A `WRITE` lock blocks other sessions' reads and writes of the table; a
  `READ` lock blocks their writes. That covers every table a statement uses --
  a join, a subquery, the `SELECT` of an `INSERT ... SELECT`, the tables behind
  a view -- and `CREATE`/`DROP TRIGGER` on it. A blocked statement waits until
  the lock is released, or fails with `1205` (lock wait timeout). The session
  holding `LOCK TABLES` may use only the tables it locked (`1100`), and write
  only those it locked `WRITE` (`1099`); locking a view locks the tables it
  reads. A new `LOCK TABLES` releases the previous one. Under `FLUSH TABLES
  WITH READ LOCK` the session may read but not write (`1223`), and a table
  created after it is not locked. Unlike MySQL, an alias (`FROM t AS a`) need
  not be locked separately, and DDL by the locking session is not checked
  against its locks. `LOCK IN SHARE MODE` is accepted as a synonym for `FOR
  SHARE`. When no explicit lock is held, locking adds no overhead.
- A single writer serializes all commits (an inherent property of the ACID
  single-file engine — there are no parallel writers or write sharding).
  Throughput under high write concurrency comes from **group commit**: many
  pending writes — now including validated **transactional** commits — are folded
  into one transaction (one fsync), so N concurrent transactions cost one fsync
  rather than N. First-committer-wins ordering and write-write conflict detection
  are preserved within a batch. The expensive per-statement work (parsing,
  constraint checks, encoding, index maintenance) runs in the connection tasks
  in parallel; only the final commit is serialized.

## Types & text

- Text compares as in MySQL 8.4's default collation, `utf8mb4_0900_ai_ci`:
  **case- and accent-insensitive** (`'café' = 'cafe'`, `'Å' = 'A'`,
  `'æ' = 'ae'`, `'ß' = 'ss'`). A column can opt into exact comparison with
  `COLLATE utf8mb4_bin` / `BINARY` in its definition, which applies to
  equality/range comparisons (`WHERE`), `UNIQUE`, `PRIMARY KEY`, secondary
  indexes, `ORDER BY`, `GROUP BY`, `DISTINCT` and equi-join keys (a `_bin`
  column sorts, groups, de-duplicates and joins by exact bytes), or into one
  that tells accents but not case apart with `COLLATE utf8mb4_0900_as_ci`
  (`'blå' <> 'bla'`, `'blå' = 'BLÅ'`), or into `COLLATE utf8mb4_unicode_ci`, for
  which `ø`, `æ`, `đ` and `ł` are letters of their own and spaces at the end do
  not count (`'bø' <> 'bo'`, `'blå' = 'bla'`, `'a' = 'a '`), everywhere the same.
  Those are the only four collations, and `utf8mb4` the only character set. One
  difference is meant: MySQL's `utf8mb4_unicode_ci` holds any two emoji, and all
  other characters above U+FFFF, for equal, and ElyraSQL's does not. Any other
  collation or character set a table declares is accepted and mapped, and
  `information_schema` reports what it was mapped to: an accent- and
  case-sensitive `..._as_cs` collation to `utf8mb4_bin`, everything else --
  `utf8mb4_general_ci`, `latin1_swedish_ci`, ... -- to `utf8mb4_0900_ai_ci`.
  MySQL's `utf8mb4_general_ci` tells a few letters apart that this one does
  not: `ø` and `o`, `æ` and `ae`, `đ` and `d`, `ł` and `l`. A column that 1.13
  or older created as `utf8mb4_0900_as_ci` or `utf8mb4_unicode_ci` was mapped
  too, and stays `utf8mb4_0900_ai_ci` until it is altered (see
  [Installation](installation.md)). A table's collation (`CREATE TABLE ...
  COLLATE=utf8mb4_bin`, `ALTER TABLE ... COLLATE ...`) reaches its text
  columns as in MySQL. Changing the collation of a primary-key column moves
  every row to a new key, in one transaction: a table that needs more than
  `ELYRASQL_TXN_MAX_BYTES` for it is refused and left as it was, and memory use
  can be a few times that. In an expression, `COLLATE` and the `BINARY` operator
  work as in MySQL -- `WHERE s COLLATE utf8mb4_bin = 'x'`, `WHERE BINARY s =
  'x'`, `ORDER BY s COLLATE utf8mb4_bin`, `GROUP BY`, `DISTINCT`, `LIKE`, `IN`,
  `MIN`/`MAX` -- with the same mapping: a `_bin` or `_cs` collation compares
  exactly, `utf8mb4_0900_as_ci` and `utf8mb4_unicode_ci` as themselves, any
  other `utf8mb4` one as `utf8mb4_0900_ai_ci`. Another character
  set's collation is 1253, an unknown name 1273, and two different explicit
  collations in one comparison 1267. `LIKE` folds a character at a time, as
  MySQL does: `'É' LIKE 'e'` matches, `'æ' LIKE 'ae'` does not.
- Full-text search: `MATCH(col, ...) AGAINST('terms' [IN BOOLEAN MODE])`
  (natural-language OR-of-terms, or boolean `+`/`-`, with relevance scoring).
  `CREATE FULLTEXT INDEX` builds a persistent inverted index that is maintained
  on INSERT/UPDATE/DELETE and used to accelerate MATCH; without one, MATCH falls
  back to a scan. Stemming uses the **Snowball** algorithms (`rust-stemmers`),
  so it is linguistically correct (`running`->`run`, `studies`->`study`, while
  `string`/`sing` are left alone) and supports many languages via
  `ELYRASQL_FULLTEXT_LANGUAGE` (default `english`; `none` disables stemming).
  It still doesn't handle synonyms, and truly irregular forms (e.g. `wolves`)
  aren't unified. Changing the language invalidates an existing index
  (rebuild with `CREATE FULLTEXT INDEX`). Vector (ANN) search is also available.
- `ENUM` and `SET` columns are sorted in the order of their members since
  1.13.46 (by their text before). An index on one holds the text, so
  `ORDER BY` sorts the rows; `MIN` and `MAX` compare the text, where MySQL
  gives the first and last member when it reads them from an index.
- `ENUM` and `SET` values are validated against their declared members. A
  `CREATE TABLE` `ENUM('a','b',...)` column is enforced via a synthesized
  `CHECK col IN (...)`, and a `SET('a','b',...)` column via a synthesized REGEXP
  CHECK that accepts any comma-separated subset (or the empty set); a non-member
  INSERT/UPDATE is rejected, and NULL is allowed on a nullable column.
- Basic spatial support: `POINT`/`GEOMETRY` columns are stored as WKT text, with
  `POINT(x,y)`, `ST_X`, `ST_Y`, `ST_Distance` (Euclidean), `ST_AsText`, and
  `ST_GeomFromText`. Only 2D points are supported; there is no spatial index or
  SRID/geodesic distance.

## Security & operations

- **Resource limits (denial-of-service surface).** Several bounds exist:
  expression depth, frame size, `IN (SELECT)` / `DISTINCT` row caps, recursive-CTE
  and stored-procedure loop caps, a `SERIALIZABLE` range cap, and a byte budget for
  string-expanding functions (`ELYRASQL_MAX_ALLOWED_PACKET`, returning `NULL` past it
  as MySQL does past `max_allowed_packet`). The behaviour that matters most in
  practice:
    - **CPU-heavy queries no longer monopolise the server.** Long synchronous
      stretches (join products, sorts, aggregation over materialised rows) run via
      `block_in_place`, and the streaming join loops yield periodically, so the
      listener and other sessions keep being polled. This needs no configuration:
      measured with **no** query timeout set, 32 concurrent runaway queries (2x the
      core count) still left a new connection answered in under 0.1 s, where
      previously it timed out entirely. Setting `ELYRASQL_QUERY_TIMEOUT_MS` adds a
      deadline on top, which the engine enforces inside its row loops so a runaway
      statement is aborted and stops consuming CPU (including work already handed to
      blocking threads).
    - **A materialising join buffers its output in memory** (`FULL`, derived-table
      and multi-table `RIGHT` joins, plus any join whose output is neither
      aggregated nor ordered — the shapes with no streaming consumer to feed).
      It is bounded by `ELYRASQL_JOIN_MAX_ROWS` per join and
      `ELYRASQL_JOIN_MAX_ROWS_TOTAL` / `ELYRASQL_JOIN_MAX_BYTES` across all of them,
      so an unconstrained join fails with a clear error instead of growing until the
      process is killed. These are fail-safe caps, not spilling — such a join must
      raise the limit or be reshaped.

      Since 1.6.0, **cross and non-equi joins no longer materialise at all**, so
      they never reach those ceilings: a three-way `ON a.id < b.id` over 20,000 rows
      used to fill 2136 MB and then be refused, and now holds the server at its
      34 MB idle footprint. The trade is that their *time* is unbounded — use
      `ELYRASQL_QUERY_TIMEOUT_MS` to bound that.
    - Connections are capped by `ELYRASQL_MAX_CONNECTIONS` (default 151, as in
      MySQL); surplus connections get error 1040, and — as in MySQL — one extra
      slot is reserved for `Admin` accounts so an operator is not locked out.
      Note that a non-admin can still occupy that reserved slot for the duration
      of its handshake before being refused, so a flood of connection attempts can
      briefly delay an administrator (MySQL behaves the same way). Prepared
      statements and streamed parameter data are bounded too
      (`ELYRASQL_MAX_PREPARED_STMTS`, `ELYRASQL_MAX_ALLOWED_PACKET`).
- Multiple persistent accounts with `CREATE USER`/`GRANT`/`REVOKE`. Privileges
  are tracked and **enforced per action**: the individual DML privileges
  `INSERT`, `UPDATE` and `DELETE` are checked separately, per target table, so a
  user granted only `INSERT` cannot `UPDATE`/`DELETE`, and revoking one write
  privilege leaves the others intact. Grants apply **globally** or **per table**.
  New accounts start with no privileges, and reads need `SELECT` globally, on
  the table, or on the columns read, as in MySQL. (DDL such as
  `CREATE`/`DROP`/`ALTER`/`CREATE INDEX` and administrative statements are gated
  at the `ADMIN` tier rather than by their individual `CREATE`/`DROP`/`ALTER`
  privileges; stored procedures and functions have `EXECUTE`, `CREATE ROUTINE`
  and `ALTER ROUTINE`.)
  **Roles** are supported: `CREATE ROLE` / `DROP ROLE`, `GRANT <role> TO <user>`
  / `REVOKE <role> FROM <user>`; a user inherits the global and per-table grants
  of every role granted to them, in every statement and for the
  administrator-only connection slot and `COM_DEBUG`. Every granted role is
  active at login, as with MySQL's `activate_all_roles_on_login = ON` (which
  `@@activate_all_roles_on_login` reports, and which cannot be turned off).
  `SET ROLE {DEFAULT | NONE | ALL | ALL EXCEPT ... | role, ...}` changes which
  of them count on the session, `SET DEFAULT ROLE {NONE | ALL | role, ...} TO
  user` sets what `SET ROLE DEFAULT` activates, and `CURRENT_ROLE()` lists the
  active ones (`` `r1`@`%`,`r2`@`%` `` or `NONE`); in a routine or trigger
  that runs as its definer it is `NONE`, and `SET ROLE` there lasts for the
  body alone. Unlike MySQL, a role granted
  to an account while it is connected counts at once on a session that has not
  narrowed its roles with `SET ROLE` (MySQL activates it at the next login or
  `SET ROLE ALL`). `GRANT ... ON db.*` is accepted and maps to a
  global grant (single default database).
  **Per-column** SELECT grants are
  enforced (`GRANT SELECT(col, ...) ON t TO u`): a column-restricted user may
  only read those columns of `t` — querying an ungranted column (including via
  `SELECT *` or a `WHERE`/`ORDER BY` reference) is denied. Enforcement covers
  single-base-table selects; a column-restricted table used in a join,
  subquery, set operation or `INSERT ... SELECT`, or read by an `UPDATE` or
  `DELETE` (its `WHERE`, a join, a computed value), is denied (deny-safe).
  `SHOW TABLES` and `information_schema` still list every table, with its
  columns, views' definitions and triggers' bodies, where MySQL lists only
  those the account has a privilege on. The values in `COLUMN_STATISTICS` are
  shown for columns the account may read only (since 1.13.46).
- An optional **audit log** (`--audit-log <path>`) appends one tab-separated
  line per executed statement (`timestamp  conn_id  user  OK|ERR  sql`).
- **Cluster/replication authentication.** Set `ELYRASQL_CLUSTER_SECRET` (the same
  value on every node) to require a challenge-response handshake
  (`SHA1(secret‖nonce)`, constant-time) on every Raft control and replication
  connection, so an unauthenticated peer cannot inject fake writes or votes.
  Password hashes are compared in **constant time**. The replication endpoint
  **requires** a secret on every bind address (loopback included) — it is
  refused otherwise unless `ELYRASQL_ALLOW_OPEN_AUTH=1` — because any process
  that can reach the port receives a full copy of the database. Replication
  authentication is **mutual**: the primary must also prove knowledge of the
  secret to the replica before the replica applies any data, and a replica
  refuses to start without a secret. The **replication** transport can be
  **encrypted
  with TLS**: set `ELYRASQL_CLUSTER_TLS_CERT`/`_KEY` on the primary and
  `ELYRASQL_CLUSTER_TLS_CA` on the replica (which then *verifies* the primary's
  certificate — a wrong/self-signed-mismatch cert is rejected), giving
  confidentiality + server authentication, with the shared secret authenticating
  the replica (mutual auth). The **Raft control plane** (votes/AppendEntries) uses
  the **same** `ELYRASQL_CLUSTER_TLS_*` settings and is now likewise TLS-encrypted
  with peer-certificate verification, so all inter-node cluster traffic
  (replication + consensus) can be encrypted.
- **Password hardening.** New passwords (`CREATE USER` / `ALTER USER` / `SET
  PASSWORD`) must satisfy a strength policy: minimum length
  (`ELYRASQL_PASSWORD_MIN_LEN`, default 8) and a letters+digits requirement
  (`ELYRASQL_PASSWORD_REQUIRE_MIXED`, default on); set
  `ELYRASQL_PASSWORD_POLICY=off` to disable. Repeated failed logins trigger a
  **temporary account lockout** (`ELYRASQL_AUTH_MAX_FAILURES`, default 10;
  `ELYRASQL_AUTH_LOCKOUT_SECS`, default 60) to blunt brute-force attacks;
  failures and lockouts are logged. Two auth plugins are supported:
  `mysql_native_password` (default, works with every client) and
  `caching_sha2_password` (MySQL 8's default; opt-in via `ELYRASQL_AUTH_PLUGIN`,
  full authentication over TLS or via an RSA public-key exchange on a plaintext
  connection). Both verify against the stored `SHA1(SHA1(password))` digest;
  the password is never persisted in the clear.
- Hot and offline backup/restore, plus an append-only binlog for point-in-time
  recovery (`--binlog` + `elyrasql binlog-replay`). Binlog rotation/pruning is
  manual; there is no incremental (block-level) backup.
- Primary → replica replication (read replicas, warm standby), asynchronous by
  default with **semi-synchronous** (`--semi-sync-ms`) and **quorum /
  synchronous** modes (`--sync-replicas N`, optional `--sync-strict`). A commit
  waits until `N` replicas acknowledge; in strict mode a timeout fails the
  commit-confirmation instead of silently degrading. The barrier runs *after*
  the local commit (which is always durable), so it shrinks — but does not fully
  close — the failover data-loss window (there is no pre-commit 2-phase
  replication / multi-primary).
  **Automatic failover** is available in `cluster` mode via Raft-style leader
  election (majority quorum, leader-only writes/fencing) with the **election
  restriction**: a node only votes for a candidate whose log is at least as
  up-to-date (by last term, then index) as its own, so an elected leader has
  every quorum-acknowledged write. Unlike primary → replica replication, a
  cluster commits *before* it applies and acknowledges (see below), so its
  failover loses no acknowledged write; `--sync-strict` belongs to
  primary → replica mode and is not used. A reconnecting replica catches up
  **incrementally from the binlog** (streaming only the delta since its last
  applied LSN), falling back to a full snapshot only when the binlog is disabled
  or the needed segments were purged; the LSN counter resumes from the binlog
  across restarts. **Cluster membership is dynamic**: `elyrasql cluster-ctl
  --action add|remove` changes membership at runtime (send it to the leader,
  which propagates it to followers via heartbeats; a follower refuses it); add
  one node at a time and start a new node before adding it: it counts toward
  the commit quorum from the moment it is added, holding nothing until it
  answers. A node that needs
  entries the leader has compacted -- one added to a running cluster, or one
  down for long -- is sent a **snapshot** of the leader's database instead,
  a part at a time, and continues with entries from there. While it installs
  one it refuses queries ("installing a snapshot") and does not stand for
  election; an install that is interrupted is discarded and the node starts
  over as a new member. All nodes of a cluster must run a version that
  supports snapshots: upgrade them together. A membership change also reaches followers only with the leader's
  heartbeats, so one made just before the leader fails can be lost. A node stands for election only once a majority
  would vote for it (PreVote), so a node that hears from no leader -- not
  yet added, or cut off -- does not depose the one there is. An even-node
  cluster can, rarely, need an extra election round to break a tie — run an
  odd number of nodes. Election state
  (current term + vote) is persisted to a `<data>.raftstate` file so a restarted
  node never double-votes in a term (a Raft safety requirement). In `cluster`
  mode the **live write path runs through the Raft replicated log**: the leader
  appends each write to the log, replicates it via `AppendEntries`, **commits it
  once a quorum has it**, and only then **applies** it and acknowledges the
  client (pre-commit / 2-phase). Followers append (with the consistency check +
  conflicting-suffix truncation) and apply up to the leader's commit index. With
  the §5.4.1 election restriction this is **no-data-loss failover**: an
  acknowledged write is on a quorum's durable log and any new leader has it.
  A write cannot be acknowledged without a quorum. A node that cannot write
  its Raft log or election state (a full or failing disk) acknowledges
  nothing until it can: a leader steps down, a follower stops answering the
  leader, and the node neither grants votes nor stands for election. Once
  writes work again it rewrites its log file whole and takes part again. A
  Raft log or election state that cannot be read stops the node from
  starting. Committed entries are applied in batches, each in one
  transaction together with the index of its last entry, so a restarted node
  goes on from the last entry its database holds. The replication path is
  **batched for throughput**: the leader holds persistent `AppendEntries`
  connections to followers, appends are fsynced once per round (not per write),
  and committed entries are applied together through the DB's group commit — so
  concurrent writers reach hundreds of committed writes/second even though a
  single sequential write is fsync-latency-bound. The leader holds a **lease**:
  it renews leadership each round it confirms contact with a quorum, and **steps
  down** if it cannot for the lease window (below the minimum election timeout).
  A leader partitioned from its quorum therefore relinquishes leadership — its
  in-flight writes fail fast and a healthy majority elects a new leader — rather
  than hanging. Because the lease is shorter than the election timeout, a
  lease-valid leader is guaranteed to still be the leader, so its local reads are
  linearizable without a quorum round-trip. The Raft log is **compacted**: each
  node discards applied entries beyond the last `ELYRASQL_RAFT_LOG_KEEP_ENTRIES`
  (or `ELYRASQL_RAFT_LOG_KEEP_BYTES`), keeping only the boundary term for the
  consistency check -- the applied database is the snapshot. A member that is
  down does not hold compaction back: it is sent a snapshot when it returns.
  A follower that is behind is sent its entries at most about
  `ELYRASQL_RAFT_APPEND_MAX_BYTES` (1 MiB) per `AppendEntries`, round after
  round, so each arrives within the exchange's deadline. Each record of the
  `<data>.raftlog` file is followed by a CRC32 of it: a record damaged on disk
  ends the log there, as a write cut short by a crash does, and is not
  applied. A log written by an earlier release opens as before and gets its
  checksums at its next write; an earlier release reads a log with them,
  skipping them. The older `primary`/`replica` mode remains asynchronous
  (semi-sync/quorum barrier).

## Wire protocol

- The MySQL wire layer is a **first-party crate (`elyra-wire`)**, forked from
  `opensrv-mysql`, so protocol behaviour is ours to fix and extend (this is what
  enabled rustls 0.23 and `caching_sha2_password`).
- **Binary (native) prepared statements** work for the common shapes, including
  repeated prepares on one connection (a packet-reader desync that affected
  drivers pipelining commands — e.g. PDO/mysqlnd with
  `PDO::ATTR_EMULATE_PREPARES => false` — is fixed). By default `PREPARE`
  reports no result columns; with `ELYRASQL_STMT_DESCRIBE` on it reports the
  exact columns for single **and** joined/multi-table SELECTs, set operations,
  and (since 1.13.42) derived tables, CTEs, `TABLE`, `VALUES ROW()`
  and `JSON_TABLE`, so `SELECT *` over a join resolves its columns (not a
  `USING`/`NATURAL` join). Qualified wildcards (`SELECT a.*`) and projections over
  `information_schema` are supported at both prepare and execution time.
  Client-side (emulated) prepared statements remain the widest-compatibility
  default; PyMySQL and sqlx bind client-side and are unaffected.
- **`LOAD DATA INFILE`** reads a **server-side** file and bulk-inserts it
  (requires ADMIN, like MySQL's `FILE` privilege): `LOAD DATA INFILE '<path>'
  [REPLACE | IGNORE] INTO TABLE t [PARTITION (...)] [FIELDS [TERMINATED BY
  '...'] [[OPTIONALLY] ENCLOSED BY '...'] [ESCAPED BY '...']] [LINES [STARTING
  BY '...'] [TERMINATED BY '...']] [IGNORE n LINES] [(cols)]`, with `\N` for NULL. Rows are
  grouped into bounded 50,000-row insert units to amortize parsing and durable
  commits without allowing an individual statement to grow indefinitely. Client-
  side `LOAD DATA LOCAL INFILE` (streaming the file over the wire) is not
  supported. A `SET` clause and `@variables` in the column list are 1235 (since
  1.13.46; the `SET` was ignored). Since 1.13.46 the file is
  read as MySQL reads it, escapes and quotes included. It is read as UTF-8:
  another `CHARACTER SET` is 1235, and so are fields of fixed width (`FIELDS
  TERMINATED BY ''`).
- Authentication offers `mysql_native_password` (default) and
  `caching_sha2_password` (MySQL 8's default; opt-in via `ELYRASQL_AUTH_PLUGIN`).
  Connection salts come from the OS CSPRNG. `caching_sha2_password` runs full
  authentication — cleartext over TLS, or an RSA public-key exchange on a
  plaintext connection.

Have a need that isn't listed? Open an issue on
[GitHub](https://github.com/kwhorne/ElyraSQL/issues).

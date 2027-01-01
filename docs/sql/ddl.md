# Tables & DDL

## CREATE TABLE

```sql
CREATE TABLE users (
  id     BIGINT PRIMARY KEY,
  name   TEXT NOT NULL,
  email  TEXT,
  age    BIGINT
);
```

- `PRIMARY KEY` may be a column option or a table constraint, and may be
  **composite**:

  ```sql
  CREATE TABLE enroll (
    student BIGINT,
    course  TEXT,
    grade   BIGINT,
    PRIMARY KEY (student, course)
  );
  ```

- Rows are **clustered** on the primary key: stored physically in key order,
  so PK lookups and range scans are `O(log n)`.
- A table without a primary key gets a hidden auto-incrementing row id.
- `CREATE TABLE IF NOT EXISTS` is supported.
- `NOT NULL` is enforced on insert and update.

## CREATE INDEX

Secondary B-tree indexes, single or composite:

```sql
CREATE INDEX users_email ON users (email);
CREATE INDEX ev_year_month ON events (year, month);
```

Indexes accelerate equality (`col = x`, and full-key equality for composite
indexes) and single-column range predicates (`>`, `>=`, `<`, `<=`, `BETWEEN`).
They are maintained automatically on `INSERT`, `UPDATE`, and `DELETE`.

Creating an index on a `VECTOR` column builds an HNSW index — see
[Vector Search](vector-search.md).

## ALTER TABLE

```sql
ALTER TABLE users ADD COLUMN status TEXT NOT NULL DEFAULT 'active';
ALTER TABLE users DROP COLUMN age;
ALTER TABLE users RENAME COLUMN email TO email_address;
ALTER TABLE users RENAME TO members;
ALTER TABLE users MODIFY COLUMN qty BIGINT;
ALTER TABLE users CHANGE COLUMN note remark TEXT;
ALTER TABLE users ALTER COLUMN status SET DEFAULT 'new';
ALTER TABLE users ALTER COLUMN status DROP DEFAULT;
ALTER TABLE users ALTER COLUMN status SET NOT NULL;
ALTER TABLE users ADD PRIMARY KEY (id);
ALTER TABLE users DROP PRIMARY KEY, ADD PRIMARY KEY (id, region);
ALTER TABLE users ADD FULLTEXT INDEX ft (note), RENAME INDEX a TO b;
ALTER TABLE users ALTER CHECK positive NOT ENFORCED;
```

- **ADD COLUMN** backfills existing rows with the default (or `NULL`). Adding a
  `NOT NULL` column requires a `DEFAULT`.
- **DROP COLUMN** rewrites rows and remaps key/index positions. A primary-key
  or indexed column cannot be dropped (drop the index first).
- **RENAME COLUMN** is a metadata-only change.
- **MODIFY / CHANGE COLUMN** retypes a column (existing values are converted),
  renames it (`CHANGE`), and resets its options (nullability, default). The
  type of a primary-key column cannot be changed; its collation can.
- **ALTER COLUMN** sets or drops a `DEFAULT`, or toggles `NOT NULL`.
- **ADD PRIMARY KEY** validates existing values, atomically reclusters the
  table on the new key, and rebuilds its secondary indexes. NULL or duplicate
  key values reject the whole ALTER without changing the table.
- **DROP PRIMARY KEY** (since 1.14.2) stores the rows under hidden row ids; the
  key's columns stay `NOT NULL`. An `AUTO_INCREMENT` column needs another key
  (1075), or to lose the attribute in the same statement: `MODIFY id INT NOT
  NULL, DROP PRIMARY KEY`.
- Either of them, or both, is written in batches whatever the table's size.
  Beside other clauses the rewrite is one transaction, bounded by
  `ELYRASQL_TXN_MAX_BYTES`.
- Type conversions follow MySQL-style leniency (e.g. `'10'` → `10`, `99` →
  `'99'`).
- **RENAME TABLE** re-keys the data and rebuilds index entries.

## Constraints

```sql
CREATE TABLE users (
    id    BIGINT PRIMARY KEY,
    email TEXT UNIQUE,
    age   BIGINT CHECK (age >= 0)
);

CREATE TABLE orders (
    id   BIGINT PRIMARY KEY,
    uid  BIGINT,
    FOREIGN KEY (uid) REFERENCES users(id) ON DELETE CASCADE
);
```

- **PRIMARY KEY**, **UNIQUE** (column, table, or `CREATE UNIQUE INDEX`), and
  **NOT NULL** are enforced (duplicate key → error 1062). Multiple `NULL`s are
  allowed in a unique index.
- **CHECK(expr)** (column- or table-level) is enforced on INSERT/UPDATE; it
  passes when the expression is TRUE or NULL and fails only when FALSE. With
  `NOT ENFORCED` (since 1.14.2) it is kept and shown, and checks nothing until
  `ALTER TABLE t ALTER CHECK c ENFORCED`.
- **FOREIGN KEY** requires a matching parent row in a primary key or unique
  index (error 1452). `ON DELETE` supports `RESTRICT`/`NO ACTION` (default,
  blocks), `CASCADE` (deletes children), and `SET NULL`. Referencing columns
  are automatically indexed.

## Character set and collation

The default character set is **`utf8mb4`** and the default collation is
**`utf8mb4_0900_ai_ci`**, matching MySQL 8. That collation is both
case-insensitive and *accent-insensitive*, so text sorts and compares by base
letter:

```sql
SELECT 'café' = 'cafe';      -- 1
SELECT 'Straße' = 'Strasse';  -- 1
SELECT 'Æ' = 'æ';             -- 1
SELECT 'ae' = 'æ';            -- 1  (æ expands to ae)
```

To tell accents apart but not case, declare a column or a table
`COLLATE utf8mb4_0900_as_ci`; to have `ø` and `æ` as letters of their own and
other accents ignored, `COLLATE utf8mb4_unicode_ci`; to compare exactly,
`COLLATE utf8mb4_bin`:

```sql
CREATE TABLE places (name VARCHAR(80) COLLATE utf8mb4_0900_as_ci, UNIQUE KEY (name));
INSERT INTO places VALUES ('Bø'), ('Bo');          -- two different names
SELECT name FROM places WHERE name = 'BØ';         -- Bø
```

In the default collation, ordering follows the same folding, so Nordic and other European text interleaves
with ASCII instead of sorting after `z`:

```
Ærlig, ål, Ape, ape, cafe, café, cat, øl, Strasse, Straße, zz
```

(`Ærlig` folds to `aerlig`, `ål` to `al`, `øl` to `ol`, `Straße` to `strasse`.)

The folding table is derived from MySQL's own primary weights, so equality and
ordering agree with MySQL for Latin text. **Known limitation:** characters that
have their own primary weight in MySQL (`þ`, `ŋ`, `ı`) are case-folded but not
reduced to ASCII, and non-Latin scripts (Greek, Cyrillic, CJK) order by codepoint
rather than full UCA weights.

### Case-sensitive columns

Declare a column with a binary collation to make it case-sensitive:

```sql
CREATE TABLE tokens (
    id    BIGINT PRIMARY KEY,
    token TEXT COLLATE utf8mb4_bin UNIQUE   -- case-sensitive unique
);
```

A `COLLATE ..._bin` (or `BINARY`) column compares case-sensitively in `WHERE`
(equality and ranges, with or without an index) and enforces case-sensitive
`UNIQUE` / `PRIMARY KEY`. Note: `ORDER BY`, `GROUP BY`, `DISTINCT` and join keys
currently still use the default case-insensitive collation even for `_bin`
columns — see [Limitations](../limitations.md).

## Column defaults, AUTO_INCREMENT, and generated columns

```sql
CREATE TABLE items (
    id     BIGINT PRIMARY KEY AUTO_INCREMENT,
    name   TEXT,
    status TEXT   DEFAULT 'active',
    qty    BIGINT DEFAULT 1,
    price  BIGINT,
    total  BIGINT GENERATED ALWAYS AS (price * qty) STORED
);
```

- **`DEFAULT <expr>`** — used when the column is omitted from an `INSERT`.
- **`AUTO_INCREMENT`** — when the column is omitted, `NULL`, or `0`, the next
  value from a per-table counter is assigned. An explicit larger value advances
  the counter. The counter persists in the database file.
- **`ON UPDATE CURRENT_TIMESTAMP`** — on a `DATETIME` or `TIMESTAMP`: set to
  the statement's time in every row an `UPDATE` changes, unless the statement
  assigns the column (since 1.13.43; ignored before).
- **`GENERATED ALWAYS AS (<expr>) STORED`** — computed from other columns on
  every `INSERT` and `UPDATE`; any supplied value is ignored. `VIRTUAL`
  generated columns are treated as stored.

## CREATE TABLE ... AS SELECT

```sql
CREATE TABLE big_sales AS SELECT id, amount FROM sales WHERE amount >= 100;
CREATE TABLE totals AS SELECT region, SUM(amount) AS total FROM sales GROUP BY region;
```

The new table's columns are derived from the query's output and the result rows
are copied in. Columns, keys and constraints may be declared too (since 1.14.2):

```sql
CREATE TABLE seen (id INT AUTO_INCREMENT PRIMARY KEY, UNIQUE KEY (email))
  IGNORE SELECT email, name FROM visits;
```

Declared columns the query lacks come first, and one of a name it has declares
that column. `IGNORE` leaves out a row whose key is taken, `REPLACE` keeps the
last one; without either it is error 1062 and no table.

## CREATE TABLE ... LIKE

```sql
CREATE TABLE sales_archive LIKE sales;
```

Copies the structure (columns, primary key, indexes, and since 1.14.2
partitions) of an existing table without copying any rows.

## Column order

```sql
ALTER TABLE users ADD COLUMN email VARCHAR(100) AFTER name;
ALTER TABLE users MODIFY email VARCHAR(200) FIRST;
ALTER TABLE users ADD (a INT, b VARCHAR(5));
```

`FIRST` and `AFTER` place the column (since 1.13.43; they were
ignored before). Each clause sees the columns as the ones before it left them.
Moving a column, or adding one anywhere but last, rewrites the table's rows.
The statement takes effect as a whole or not at all.

## RENAME TABLE

```sql
RENAME TABLE a TO b;
RENAME TABLE a TO tmp, b TO a, tmp TO b;   -- swap two tables
```

The renames are made in order, all of them or none. Views can be renamed too,
materialized ones cannot. A list of several is one transaction, bound by
`ELYRASQL_TXN_MAX_BYTES`; a single table is renamed whatever its size.

## CHECK, CHECKSUM, OPTIMIZE, REPAIR and ANALYZE TABLE

```sql
CHECK TABLE users, orders;
CHECKSUM TABLE users;
```

- **`CHECK TABLE`** reads every row, and checks that each index has an entry
  for each row and no others. Of a view, it checks that its tables and columns
  exist.
- **`CHECKSUM TABLE`** gives a number that depends on the rows and not on
  their order. Use it to compare two ElyraSQL tables with the same columns: it
  is not the number MySQL gives. With `QUICK` it is `NULL`, as in InnoDB.
- **`OPTIMIZE TABLE`** updates the statistics, as `ANALYZE TABLE` does, and
  says so. It does not make the database file smaller.
- **`REPAIR TABLE`** answers that the storage engine does not support it, as
  InnoDB does.

## TRUNCATE TABLE

```sql
TRUNCATE TABLE logs;
```

Removes all rows and index entries and resets the auto-increment counter,
keeping the table definition.

## Introspection

```sql
SHOW TABLES;
SHOW COLUMNS FROM users;
DESCRIBE users;   -- or DESC users
SHOW CREATE TABLE users;
SHOW INDEX FROM users;   -- or SHOW KEYS FROM users
SHOW CREATE VIEW active_users;
SHOW TRIGGERS LIKE 'orders';          -- the triggers on a table
SHOW CREATE TRIGGER orders_ai;
SHOW PROCEDURE STATUS WHERE Db = 'elyra';
SHOW CREATE PROCEDURE add_order;
SHOW CREATE DATABASE elyra;
```

`SHOW CREATE TABLE` reconstructs the `CREATE TABLE` DDL (columns, defaults,
auto-increment, generated columns, primary key, indexes, `CHECK` and foreign
key constraints, and partitioning) in the form MySQL prints (since
1.13.44). Of a view, it answers
as `SHOW CREATE VIEW` does, with the view's definer and `SQL SECURITY`. `SHOW
CREATE PROCEDURE` gives the procedure back as it was written, parameter types
included (a procedure created before 1.12.9, when they were not yet recorded,
without them). These are the statements `mysqldump` reads; see
[Dumping with mysqldump](../backup.md#dumping-with-mysqldump). `SHOW INDEX` /
`SHOW KEYS` lists one row per index column
(`Table | Non_unique | Key_name | Seq_in_index | Column_name | ... | Index_type`).

`SHOW COLUMNS` / `DESCRIBE` return the familiar
`Field | Type | Null | Key | Default | Extra` layout, where `Key` is `PRI`
(primary key), `UNI` (unique index), or `MUL` (leading column of a secondary
index), and `Extra` shows `auto_increment` or `STORED GENERATED`.

### INFORMATION_SCHEMA

`information_schema.tables` and `information_schema.columns` are queryable
virtual tables, so you can filter, group, and aggregate over the catalog:

```sql
SELECT table_name FROM information_schema.tables;

SELECT column_name, data_type, is_nullable, column_key, extra
FROM information_schema.columns
WHERE table_name = 'users'
ORDER BY ordinal_position;

SELECT table_name, COUNT(*) AS columns
FROM information_schema.columns GROUP BY table_name;
```

`information_schema.tables` lists views beside tables, as MySQL does: with
`TABLE_TYPE` `VIEW`, the comment `VIEW`, and NULL in the columns only stored
tables have (`ENGINE`, `TABLE_ROWS`, `AUTO_INCREMENT`, ...). `SHOW TABLE
STATUS` lists them the same way.

A view's columns are in `information_schema.columns`, and `SHOW COLUMNS` /
`DESCRIBE` describe them, as MySQL does and without reading a row. A column
that is a table's column, named as it is or through `*`, is described as that
column is declared (`varchar(20)`, `NOT NULL`, its default), but may be NULL on
the padded side of an outer join. A computed column is typed as MySQL types it:
`amt * 2` over a `DECIMAL(10,2)` is `decimal(11,2)`, `SUM(amt)` is
`decimal(32,2)`, `COUNT(*)` is `bigint`, `CONCAT(name, code)` is
`varchar(23)`. An expression without such a rule is described as `text`. A
view that no longer resolves (a table it reads was dropped) is left out of
`information_schema.columns`, and `SHOW COLUMNS` of it is error 1356.

## Views

```sql
CREATE VIEW big_sales AS
    SELECT id, region, amount FROM sales WHERE amount >= 100;

CREATE VIEW region_totals(region, total) AS
    SELECT region, SUM(amount) FROM sales GROUP BY region;

CREATE OR REPLACE VIEW big_sales AS SELECT id FROM sales WHERE amount >= 200;

DROP VIEW big_sales;
```

Views are stored SELECT statements, expanded as derived tables when queried.
They support an optional column list, `OR REPLACE`, joins, aggregation over the
view, and views that reference other views.

### Writing through a view

Since 1.14.2, `INSERT`, `REPLACE`, `UPDATE` and `DELETE` write through a view
over one table, or over another such view:

```sql
CREATE VIEW open_orders (id, owner, state) AS
    SELECT order_id, user_id, status FROM orders WHERE status < 5
    WITH CHECK OPTION;

UPDATE open_orders SET state = 2 WHERE owner = 7;   -- only rows the view shows
INSERT INTO open_orders VALUES (100, 7, 9);         -- 1369: the view would not show it
```

The statement runs on the table with the view's `WHERE` added, so the table's
triggers, constraints and defaults apply.

- A view with an aggregate, `GROUP BY`, `HAVING`, `DISTINCT`, `UNION`, `LIMIT`,
  a window function, a derived table, a CTE, an outer join, a subquery that
  reads its own table or `ALGORITHM=TEMPTABLE` cannot be written through: 1288,
  or 1471 for an `INSERT`. A computed column cannot be assigned (1348), and a
  view that has one, or one column twice, takes no `INSERT` (1471). A column
  the view leaves out that has no default is 1423.
- **`WITH [CASCADED | LOCAL] CHECK OPTION`** refuses a row the view would not
  show (1369). `CASCADED`, the default, checks the views under it too; `LOCAL`
  only its own `WHERE` and what those views check themselves. On a view that
  cannot be written through it is 1368. Without the option a view accepts rows
  it does not show, as in MySQL.
- `REPLACE` deletes no row the view does not show (3059). `ON DUPLICATE KEY
  UPDATE` does update such a row, in MySQL too; `WITH CHECK OPTION` holds it to
  what the view shows afterwards.
- Writing takes the privilege on the view, and the definer's (or, for `SQL
  SECURITY INVOKER`, the caller's) on the table: 1356 without the latter. A
  view created before 1.12.7 takes the caller's.
- Not supported (1235): writing one table of a join view, a check option or
  `REPLACE` whose view has a subquery that reads the row's own columns
  (`WHERE EXISTS (... = t.id)`), and `PARTITION (...)` on a view. In a
  multi-table `UPDATE` or `DELETE` a view can be read, not written (1288).

`ALTER VIEW v [(columns)] AS ...` replaces a view that exists (1146 if it does
not, 1347 for a table), and keeps the definer, `SQL SECURITY` and `ALGORITHM`
it does not name.

### Definer and SQL SECURITY

```sql
CREATE ALGORITHM=UNDEFINED DEFINER=`app`@`%` SQL SECURITY DEFINER VIEW my_docs AS
    SELECT * FROM docs WHERE owner = SUBSTRING_INDEX(USER(), '@', 1);

CREATE SQL SECURITY INVOKER VIEW all_docs AS SELECT * FROM docs;
```

The clauses are MySQL's, in the form `mysqldump` writes them. `ALGORITHM` is
kept and changes no plan; a `TEMPTABLE` view cannot be written through.

- **`SQL SECURITY DEFINER`** (the default): the view reads its tables with its
  definer's privileges, so a user granted `SELECT` on the view alone can read
  through it. The definer is `DEFINER = account`, or whoever creates the view.
  When the definer is a stored account, its privileges on the tables are
  checked on every query; `root` and the accounts configured at startup are
  administrators and read everything. Views created before 1.12.7 run as
  `root@%`.
- **`SQL SECURITY INVOKER`**: the view reads with the privileges of whoever
  queries it, who needs `SELECT` on the tables as well as on the view.

A user who may not read what a view reads gets MySQL's error 1356, which names
the view and not the tables behind it. `CURRENT_USER()` inside a view is its
definer, or the invoker for an `INVOKER` view; `information_schema.VIEWS`
reports both. `DEFINER = account` is also accepted on `CREATE PROCEDURE`,
`FUNCTION`, `TRIGGER` and `EVENT`, and not recorded: those run as `root@%`.

## DROP TABLE

```sql
DROP TABLE members;
DROP TABLE IF EXISTS members;
```

A table that another table's foreign key refers to is refused (3730), unless
that table is dropped in the same statement or `foreign_key_checks` is 0.
`TRUNCATE TABLE` refuses it with 1701.

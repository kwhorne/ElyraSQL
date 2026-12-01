# Framework Integration

ElyraSQL speaks the MySQL wire protocol, so application frameworks connect to it
with their standard **MySQL** driver — no special client. This page collects the
recommended connection settings per framework so a stock app runs cleanly.

The one setting that matters across drivers: prefer **client-side (emulated)
prepared statements**. ElyraSQL supports native (binary) prepared statements for
common query shapes, but by default `PREPARE` reports no result columns (they
arrive with each `EXECUTE`; see `ELYRASQL_STMT_DESCRIBE` below); emulated
prepares send fully-formed queries and are universally supported. Drivers that
bind client-side (PyMySQL) need no change.

---

## Laravel (Eloquent)

ElyraSQL runs Laravel migrations, Eloquent models and relationships, the query
builder, transactions, and pagination.

### Recommended configuration

`config/database.php` → `connections.mysql`:

```php
'mysql' => [
    'driver'    => 'mysql',
    'host'      => env('DB_HOST', '127.0.0.1'),
    'port'      => env('DB_PORT', '3307'),
    'database'  => env('DB_DATABASE', 'elyra'),
    'username'  => env('DB_USERNAME', 'root'),
    'password'  => env('DB_PASSWORD', ''),
    'charset'   => 'utf8mb4',
    'collation' => 'utf8mb4_unicode_ci',
    'prefix'    => '',
    'strict'    => false,
    'options'   => [
        // ElyraSQL: use client-side prepared statements.
        PDO::ATTR_EMULATE_PREPARES => true,
    ],
],
```

`.env`:

```ini
DB_CONNECTION=mysql
DB_HOST=127.0.0.1
DB_PORT=3307
DB_DATABASE=elyra
DB_USERNAME=root
DB_PASSWORD=
```

### Why these settings

- **`DB_DATABASE=elyra`** — ElyraSQL keeps every table in a single database,
  `elyra`. Another name works too: ElyraSQL accepts it as an alias and reports it
  as the `information_schema` schema, which is what `Schema::hasTable()` /
  `hasColumn()` and `SHOW` introspection look for. It does not give a separate
  set of tables: two applications pointed at different names share one, so give
  each application its own ElyraSQL instance.
- **`PDO::ATTR_EMULATE_PREPARES => true`** — see the note above; required for
  parameter-bound queries to behave correctly today.
- **`'strict' => false`** — avoids Laravel issuing `SET SESSION sql_mode=...`
  with modes ElyraSQL does not model; functionally a no-op either way, but
  keeps the session-setup quiet.

### What works

A full Eloquent workload runs cleanly:

- **Migrations** — `Schema::create` with `$table->id()`, `string()`, `integer()`,
  `decimal()`, `boolean()`, `timestamps()`, `$table->foreignId()->constrained()
  ->onDelete('cascade')`, `unique()`, `index()`, and `Schema::table(...)` changes.
- **Models & CRUD** — `create()` (with correct `lastInsertId`), `find()`,
  `where()`, `update()`, `delete()`, `count()`, `whereIn()`, `orderBy()`,
  `pluck()`.
- **Relationships** — `hasMany`/`belongsTo`, eager loading (`with()`),
  `withCount()`, aggregates over relations.
- **Query builder** — `join()`, `select()`, `selectRaw()` aggregates, `groupBy()`
  + `havingRaw()`, `exists()`, `paginate()`, `updateOrInsert()`.
- **Transactions** — `DB::transaction()`, `beginTransaction()`/`commit()`/
  `rollBack()` (`PDO::inTransaction()` is reported correctly).

### Known caveats

- `GROUP BY ... WITH ROLLUP` and comma-style multi-table `UPDATE t1, t2 SET ...`
  are not parsed (use a `JOIN` for the latter). These are rare in Eloquent.
- Keep `PDO::ATTR_EMULATE_PREPARES => true` for the widest coverage; native
  prepared statements handle common shapes but not yet every query.

---

## PHP / PDO (framework-agnostic)

```php
$pdo = new PDO(
    'mysql:host=127.0.0.1;port=3307;dbname=elyra;charset=utf8mb4',
    'root',
    '',
    [
        PDO::ATTR_EMULATE_PREPARES => true,
        PDO::ATTR_ERRMODE          => PDO::ERRMODE_EXCEPTION,
    ]
);
```

Symfony (Doctrine DBAL) and any other PDO-based stack use the same
`PDO::ATTR_EMULATE_PREPARES => true` option under `driverOptions`.

---

## Python

**PyMySQL** and **mysqlclient** bind parameters client-side, so no special
option is needed:

```python
import pymysql
conn = pymysql.connect(host="127.0.0.1", port=3307, user="root",
                       password="", database="elyra", charset="utf8mb4",
                       autocommit=True)
```

**Django** — set `ENGINE` to `django.db.backends.mysql` with the standard
options; use `NAME = "elyra"`.

**SQLAlchemy** — `mysql+pymysql://root:@127.0.0.1:3307/elyra`.

---

## Rust

**sqlx** (MySQL) connects with a plain URL and no options:

```rust
let pool = sqlx::mysql::MySqlPoolOptions::new()
    .connect("mysql://root:@127.0.0.1:3307/elyra").await?;
```

sqlx runs one statement on every new connection before anything the application
asks for:

```sql
SET sql_mode=(SELECT CONCAT(@@sql_mode, ',PIPES_AS_CONCAT,NO_ENGINE_SUBSTITUTION')),time_zone='+00:00'
```

Both halves are accepted since 1.11.2. Before that, each was refused with error
1235 and **no sqlx application could connect at all** — the failure arrived
before the first real query. The `Any` driver and anything generic over
`AnyPool` were affected too, since they cannot turn the statement off.

Two things to know about what that statement does here:

- `time_zone='+00:00'` is honoured exactly: ElyraSQL evaluates `NOW()` and the
  other temporal functions in UTC (`@@system_time_zone` is `UTC`), which is what
  sqlx's `chrono`/`time` types assume. A **numeric offset** (`+HH:MM` within
  `±14:00`) is honoured too: the local now-family follows it, the `UTC_*` forms
  and an absolute `UNIX_TIMESTAMP()` stay in UTC. A **named zone**
  (`Europe/Oslo`) is still refused, needing a zone table with DST rules a fixed
  offset cannot express.
- `PIPES_AS_CONCAT` is honoured: with it set, `||` concatenates; without it,
  `||` is logical OR, as in MySQL. A view, `CHECK` or generated column keeps
  the meaning of the mode it was created in.

Set `ELYRASQL_STMT_DESCRIBE=on` on the server if a driver needs prepared-result
columns resolved by name at prepare time (sqlx benefits from this).

---

## Node.js

**mysql2** — use the standard connection; for parameterized queries prefer the
query API (client-side substitution) over the native prepared-statement
`execute()` path:

```js
const mysql = require('mysql2/promise');
const conn = await mysql.createConnection({
  host: '127.0.0.1', port: 3307, user: 'root', password: '', database: 'elyra',
});
```

---

## General checklist

1. Use the MySQL driver, host `127.0.0.1`, port `3307` (or your `--listen`).
2. Database name **`elyra`**.
3. Charset **`utf8mb4`**.
4. Prefer **emulated / client-side prepared statements** where the driver
   offers the choice.

See [MySQL Compatibility](mysql-compatibility.md) for the supported SQL surface
and [Limitations](limitations.md) for current gaps.

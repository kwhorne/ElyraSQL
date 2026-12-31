# Embedded (in-process)

ElyraSQL runs as a library inside your own process, with no server, no socket
and no MySQL wire protocol. You open the `.edb` file directly and execute SQL
against it.

The SQL semantics are identical to the server's, because it is the same engine:
`elyra-engine` depends on the storage layer and on nothing above it, so the
server and the embedded library differ only in what wraps the engine. A file
written in-process opens in `elyrasql serve`, and a file the server wrote opens
in-process — the same file, either way.

```rust
use elyra_embed::{Database, Value};

let db = Database::open("app.edb")?;
let conn = db.connect();

conn.execute("CREATE TABLE users (id INT PRIMARY KEY AUTO_INCREMENT, name TEXT)")?;
conn.execute("INSERT INTO users (name) VALUES ('Ada')")?;

let rows = conn.query("SELECT name FROM users")?;
assert_eq!(rows.get(0, "name"), Some(&Value::Text("Ada".into())));
```

## When to use it

Embedded mode suits the cases where a server is overhead rather than
infrastructure:

- **Test suites.** Real MySQL semantics with no container to start, no port to
  allocate and no fixture to tear down. `Database::temporary()` gives a fresh
  database per test, deleted when the handle drops.
- **Local development.** The same file format as production, so a database can
  be copied between the two without conversion.
- **CLI tools and desktop applications** that need SQL but not a service.
- **Edge and single-tenant deployments** where one process owns its data.

Keep the server where you need what a server gives you: concurrent clients from
other processes, replication, network access control, or any existing MySQL
client and ORM talking over the wire.

## One writer per file

The database file is locked exclusively, so exactly one process holds it at a
time — the same single-writer rule SQLite follows. Within that process, a
`Database` is shared freely across threads, and each unit of work takes its own
`connect()` for its own session state.

Opening a file another live handle holds fails immediately, with a distinct
`Error::StorageLocked` rather than a generic storage error, so a caller can act
on it.

**Closing is deterministic.** The storage writer runs on its own thread and holds
the file until it observes its job queue close. The file is closed when the
`Database` and every `Connection` from it are dropped, and the last of them to go
waits for the writer, so reopening the same path immediately afterwards is safe
rather than a race. This is what lets a test suite open and close the same file
in a loop.

A `Connection` may outlive the `Database` it came from: the file stays open (and a
temporary database's file stays on disk) until the connection is dropped too.

`Config::lock_wait` bounds a retry for the remaining case: a file held by
*another process* that may be shutting down. `Some(Duration::ZERO)` disables it
for a caller who wants to *detect* a conflict rather than wait one out.

## Everything blocks

The engine is async internally. `elyra-embed` owns a Tokio runtime and drives it,
so every method returns a plain value and callers need no runtime of their own.

The trade-off is that these methods cannot be called from inside an async
context — blocking on a runtime that is already entered on the thread would
deadlock, which Tokio reports by panicking. Every entry point checks for an
ambient runtime and returns an error instead. Async callers should use
`elyra-engine` directly; it is a normal async API and the facade adds nothing
they need.

## Reading values

`Value` carries the engine's own representation: `Decimal` is an unscaled
integer and a scale, `Date` is a day count. Match on it when you want the typed
value, and call `to_wire_string()` when you want the text a `mysql` client would
print — that is the exact rendering the server sends, with `None` for SQL NULL.

```rust
for row in rows.iter() {
    let text: Vec<String> = row.iter()
        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
        .collect();
    println!("{}", text.join("\t"));
}
```

## From C, and from languages with an FFI

`elyra-embed-capi` exposes the same API over a C ABI, as a shared or static
library, for hosts that reach Rust through FFI — PHP, Python, Node, Ruby, Go.

```bash
cargo build -p elyra-embed-capi --release
cc app.c -I crates/elyra-embed-capi/include -L target/release -lelyrasql -o app
```

```c
#include "elyrasql.h"

ElyraDb *db = NULL;
if (elyra_db_open("app.edb", &db) != ELYRA_OK) {
    fprintf(stderr, "%s\n", elyra_last_error());
    return 1;
}

ElyraConn *conn = NULL;
elyra_db_connect(db, &conn);
elyra_conn_execute(conn, "INSERT INTO users (name) VALUES ('Ada')", NULL);

ElyraRows *rows = NULL;
elyra_conn_query(conn, "SELECT name FROM users", &rows);
for (size_t r = 0; r < elyra_rows_count(rows); r++) {
    printf("%s\n", elyra_rows_value(rows, r, 0));
}

elyra_rows_free(rows);
elyra_conn_free(conn);
elyra_db_free(db);
```

Fallible calls return `ELYRA_OK` or `ELYRA_ERR`, and `elyra_last_error()` carries
the message for the last failure on the calling thread. The message stays valid
until the next failing call on that thread, also across successful calls in
between. A call that hands out a handle through an out-pointer sets it to `NULL`
when it fails. Handles are opaque and each has a matching `*_free`; freeing
`NULL` is a no-op, so cleanup paths need no guard. Strings borrow from the handle they came from and are never freed
separately. A Rust panic cannot cross the boundary — the entry points abort
rather than unwind into the host.

A complete, compilable walkthrough lives in
`crates/elyra-embed-capi/examples/basic.c`.

!!! note "SQL NULL and out-of-range both read as `NULL`"
    `elyra_rows_value` returns `NULL` for a SQL NULL *and* for an index past the
    end of the result. Call `elyra_rows_is_null`, which answers 1, 0 or -1
    respectively, when the difference matters.

!!! note "Binary values"
    A value is NUL-terminated, but a binary one (`BINARY`, `VARBINARY`, `BLOB`)
    can hold NUL bytes of its own. `elyra_rows_value_len` gives its length in
    bytes; read that many from `elyra_rows_value`.

### From Python

There is no Python package, but `ctypes` from the standard library is enough.
Build the library with the `cargo` command above, and point `CDLL` at the file:
`libelyrasql.so` on Linux, `libelyrasql.dylib` on macOS.

```python
import ctypes
from ctypes import POINTER, byref, c_char_p, c_int, c_size_t, c_uint64, c_void_p

lib = ctypes.CDLL("target/release/libelyrasql.so")

# Declare every function you call. Without this, ctypes cuts returned pointers to
# 32 bits, and the program can crash.
for name, restype, *argtypes in [
    ("elyra_last_error", c_char_p),
    ("elyra_db_open", c_int, c_char_p, POINTER(c_void_p)),
    ("elyra_db_free", None, c_void_p),
    ("elyra_db_connect", c_int, c_void_p, POINTER(c_void_p)),
    ("elyra_conn_free", None, c_void_p),
    ("elyra_conn_execute", c_int, c_void_p, c_char_p, POINTER(c_uint64)),
    ("elyra_conn_query", c_int, c_void_p, c_char_p, POINTER(c_void_p)),
    ("elyra_rows_count", c_size_t, c_void_p),
    ("elyra_rows_columns", c_size_t, c_void_p),
    ("elyra_rows_value", c_void_p, c_void_p, c_size_t, c_size_t),
    ("elyra_rows_value_len", c_size_t, c_void_p, c_size_t, c_size_t),
    ("elyra_rows_free", None, c_void_p),
]:
    function = getattr(lib, name)
    function.restype, function.argtypes = restype, argtypes


def check(status):
    if status != 0:
        raise RuntimeError(lib.elyra_last_error().decode())


class Database:
    def __init__(self, path):
        self.db, self.conn = c_void_p(), c_void_p()
        check(lib.elyra_db_open(path.encode(), byref(self.db)))
        check(lib.elyra_db_connect(self.db, byref(self.conn)))

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        lib.elyra_conn_free(self.conn)
        lib.elyra_db_free(self.db)

    def execute(self, sql):
        changed = c_uint64()
        check(lib.elyra_conn_execute(self.conn, sql.encode(), byref(changed)))
        return changed.value

    def query(self, sql):
        """Rows as tuples of bytes, with None for SQL NULL."""
        rows = c_void_p()
        check(lib.elyra_conn_query(self.conn, sql.encode(), byref(rows)))
        try:
            return [
                tuple(self._value(rows, r, c) for c in range(lib.elyra_rows_columns(rows)))
                for r in range(lib.elyra_rows_count(rows))
            ]
        finally:
            lib.elyra_rows_free(rows)

    @staticmethod
    def _value(rows, row, col):
        pointer = lib.elyra_rows_value(rows, row, col)
        if pointer is None:
            return None
        return ctypes.string_at(pointer, lib.elyra_rows_value_len(rows, row, col))


with Database("app.edb") as db:
    db.execute("CREATE TABLE IF NOT EXISTS users (id INT PRIMARY KEY AUTO_INCREMENT, name TEXT)")
    db.execute("INSERT INTO users (name) VALUES ('Ada'), (NULL)")
    for id, name in db.query("SELECT id, name FROM users"):
        print(int(id), name.decode() if name is not None else None)
```

Every value arrives as the text a MySQL client would print, so convert it to the
Python type you want. Give each thread its own connection.

!!! warning "There are no query parameters"
    The C API takes finished SQL text, has no `?` placeholders, and stops reading
    at the first NUL character. Never put text from a user straight into a
    statement. If you need parameters, run `elyrasql serve` and use a MySQL
    driver such as PyMySQL.

## What is not available in-process

- **Replication.** A replica connects to a primary over the network; the
  embedded library has no listener and no peer.
- **Accounts and grants as a security boundary.** `connect_as` exists so an
  application can exercise its own grant model, but a caller who holds the
  database file can open a second connection at any privilege level. In-process,
  privileges are a testing tool, not a control.
- **Concurrent access from other processes**, by the one-writer rule above.

## Limitations inherited from the server

Everything in [Limitations](limitations.md) applies unchanged, including the
single `elyra` database: `CREATE DATABASE` is rejected, and `USE` selects among
the schemas that exist rather than creating one.

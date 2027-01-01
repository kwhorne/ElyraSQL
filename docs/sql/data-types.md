# Data Types

| Type | Aliases accepted | Stored as | Notes |
|------|------------------|-----------|-------|
| `BIGINT` | `INT`, `INTEGER`, `SMALLINT`, `TINYINT`, `MEDIUMINT` | 64-bit signed | width is advisory, see below |
| `BIGINT UNSIGNED` | the `UNSIGNED` form of any of the above | 64-bit unsigned | negatives are refused (1264 / `22003`) |
| `DOUBLE` | `FLOAT`, `REAL` | 64-bit float | |
| `BOOL` | `BOOLEAN` | boolean | rendered as `0`/`1` |
| `TEXT` | `VARCHAR`, `CHAR`, `STRING` | UTF-8 string | |
| `BLOB` | `BYTEA` | raw bytes | |
| `DATE` | | days since 1970-01-01 | `'YYYY-MM-DD'` |
| `DATETIME` | `TIMESTAMP` | microseconds since epoch | `'YYYY-MM-DD HH:MM:SS[.ffffff]'` |
| `TIME` | | microseconds since midnight | `'HH:MM:SS[.ffffff]'` |
| `DECIMAL(p,s)` | `NUMERIC(p,s)` | exact fixed-point | scale preserved |
| `JSON` | `JSONB` | validated text | structural validation on insert |
| `VECTOR(n)` | | `n` × float32 | ANN search, see [Vector Search](vector-search.md) |

## Integer widths and `UNSIGNED`

Every integer width is stored as **64 bits**: `TINYINT`, `SMALLINT`, `MEDIUMINT`,
`INT` and `BIGINT` occupy the same space here. The declared width is still a
**constraint**, though, and a value too wide for it is refused exactly as MySQL
refuses it:

```sql
CREATE TABLE t (a TINYINT);
INSERT INTO t VALUES (300);   -- ERROR 1264 (22003): value 300 is out of range
```

`UNSIGNED` is enforced on every integer type as well. A negative value is
refused with the same error:

```sql
CREATE TABLE t (a INT UNSIGNED);
INSERT INTO t VALUES (-1);    -- ERROR 1264 (22003): invalid UNSIGNED value: -1
```

!!! note "Tables created by an older version"

    Both constraints arrived after the fact, and neither is applied
    retroactively:

    - Until **1.8.0** only `BIGINT UNSIGNED` was enforced; narrower unsigned
      types were stored as signed. A column created before then keeps the type it
      was created with and goes on accepting negatives.
    - Until **1.9.1** no width was recorded at all. A table created before then
      has no widths stored, so its columns accept any 64-bit value.

    In both cases the fix applies from the next `CREATE TABLE`, or when the
    column is re-declared with `ALTER TABLE ... MODIFY`. Nothing is rewritten on
    upgrade, so an existing database cannot start rejecting data it already
    holds.

## Character length

`CHAR(n)` and `VARCHAR(n)` keep their declared length, and a longer string is
refused in strict mode rather than stored:

```sql
CREATE TABLE t (a VARCHAR(32));
INSERT INTO t VALUES (REPEAT('x', 40));   -- ERROR 1406 (22001): data too long
```

Like integer widths, this is recorded per table when the table is created, so a
table created before 1.9.2 has no declared length stored and is not
retroactively constrained.

## Literals and coercion

Values are written as string or numeric literals and coerced to the column
type on insert:

```sql
CREATE TABLE t (
  id     BIGINT PRIMARY KEY,
  price  DECIMAL(10,2),
  d      DATE,
  ts     DATETIME,
  clock  TIME,
  doc    JSON
);

INSERT INTO t VALUES
  (1, 19.99, '2024-01-15', '2024-01-15 09:30:00', '09:30:00', '{"a":1}');
```

- **DECIMAL** keeps its declared scale exactly: `19.9` stored in
  `DECIMAL(10,2)` reads back as `19.90`, and `SUM` over decimals is exact.
- **DATE/DATETIME/TIME** accept string literals and compare correctly against
  strings (`WHERE d >= '2024-01-01'`).
- **JSON** must be structurally valid; invalid JSON is rejected. Nesting is
  bounded (200 levels) so a pathological document can't exhaust the stack.
- **VECTOR** accepts a `'[a,b,c]'` string literal of the declared dimension.
- **ENUM** and **SET** are accepted and stored as their string value; a value
  outside the declared member list is rejected.

## Arithmetic semantics

Arithmetic follows MySQL:

- **Signed integer overflow raises an error** rather than silently wrapping or
  saturating: `9223372036854775807 + 1` returns
  `ERROR 1690 (22003): BIGINT value is out of range`, in both scalar expressions
  and computed writes (`UPDATE ... SET v = v + 1`). Integer `+`, `-`, `*` are
  computed exactly (no `f64` precision loss for large values).
- **Division or modulo by zero returns `NULL`**: `1 / 0`, `1 % 0` and `MOD(1, 0)`
  are all `NULL`.
- **`DOUBLE` overflow returns `NULL`** rather than `inf`/`NaN` (e.g.
  `POW(10, 308) * 10`).
- Values above the signed range use `BIGINT UNSIGNED` (exact 64-bit unsigned),
  and `DECIMAL` arithmetic is exact to its scale.

## JSON access

Extract values from `JSON` columns with the `->` / `->>` operators or
`JSON_EXTRACT`, using MySQL-style paths (`$`, `$.key`, `$[0]`, chained):

```sql
SELECT doc->'$.name'        AS name_json,   -- returns JSON (quoted)
       doc->>'$.name'       AS name_text,   -- returns unquoted text
       doc->>'$.addr.city'  AS city,
       doc->>'$.tags[0]'    AS first_tag,
       JSON_EXTRACT(doc, '$.age') AS age
FROM docs;
```

`JSON_UNQUOTE` returns the raw scalar of a JSON value. A missing path yields
`NULL`.

### JSON functions

| Function | Description |
|----------|-------------|
| `JSON_ARRAY(v, ...)` | Build a JSON array |
| `JSON_OBJECT(k, v, ...)` | Build a JSON object from key/value pairs |
| `JSON_SET(doc, path, val, ...)` | Insert or update at each path |
| `JSON_INSERT(doc, path, val, ...)` | Set only paths that do not exist |
| `JSON_REPLACE(doc, path, val, ...)` | Set only paths that already exist |
| `JSON_REMOVE(doc, path, ...)` | Remove values at paths |
| `JSON_CONTAINS(doc, candidate[, path])` | Containment test (`1`/`0`) |
| `JSON_LENGTH(doc[, path])` | Element count (arrays/objects) |
| `JSON_KEYS(doc[, path])` | Object keys as a JSON array |
| `JSON_TYPE(val)` | `OBJECT`/`ARRAY`/`STRING`/`INTEGER`/`DOUBLE`/`BOOLEAN`/`NULL` |
| `JSON_VALID(str)` | Whether a string parses as JSON |
| `JSON_QUOTE(str)` | Wrap a string as a JSON string literal |
| `JSON_DEPTH(doc)` | Nesting depth (1 for a scalar or an empty array/object) |
| `JSON_PRETTY(doc)` | The document indented, one member per line |
| `JSON_MERGE_PATCH(doc, doc, ...)` | RFC 7396 merge: a `null` member removes the key |
| `JSON_MERGE_PRESERVE(doc, doc, ...)` | Merge keeping every value (`JSON_MERGE` is the old name) |
| `JSON_ARRAY_APPEND(doc, path, val, ...)` | Append to the array at each path |
| `JSON_ARRAY_INSERT(doc, path, val, ...)` | Insert at an array position (`$.a[0]`) |
| `JSON_OVERLAPS(doc, doc)` | Whether two documents share an element, member or value |
| `JSON_SEARCH(doc, 'one'\|'all', pattern[, escape[, path, ...]])` | Paths to the strings matching a `LIKE` pattern (case-sensitive) |
| `CAST(x AS JSON)` | Text read as JSON; any other value as the JSON scalar it is |

The aggregates `JSON_ARRAYAGG(x)` and `JSON_OBJECTAGG(key, value)` collect a
group into a JSON array or object (see [Aggregation](aggregation.md#json_arrayagg-and-json_objectagg)).
Errors carry MySQL's JSON error codes (3141 invalid JSON text, 3143 invalid
path, 3146 a value that is not JSON, 3149 a path to several values where one
place is wanted, 3153, 3154, 3158, 3165).

A path is `$` followed by `.key`, `."any key"`, `[n]`, `[last]` or `[last-n]`.
Where several values can be read (`JSON_EXTRACT`, `->`, `->>`,
`JSON_CONTAINS_PATH`, `JSON_LENGTH`, `JSON_SEARCH`, `JSON_VALUE`) it may also
have `.*`, `[*]`, `[n to m]` and `**`; `JSON_EXTRACT` then gives the values it
finds in an array.

```sql
SELECT JSON_SET('{"a":1}', '$.a', 10, '$.b', 2);   -- {"a": 10, "b": 2}
UPDATE docs SET doc = JSON_SET(doc, '$.seen', 1) WHERE id = 5;
SELECT id FROM docs WHERE JSON_LENGTH(doc, '$.tags') >= 2;
```

Nested paths (`$.a.b`, `$.a[0]`) are supported for setting, removing, and
inspecting.

!!! warning "Parenthesize in `WHERE`/`ORDER BY`"
    The parser binds `=` tighter than `->>`, so wrap the extraction in
    parentheses when comparing:

    ```sql
    SELECT id FROM docs WHERE (doc->>'$.addr.city') = 'Bergen';
    ```

## Comparison semantics

Cross-type comparisons are coerced (date vs. text, decimal vs. numeric). `NULL`
compares as unknown and sorts first under `ORDER BY`.

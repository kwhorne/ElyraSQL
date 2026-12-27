# Security

## Authentication

ElyraSQL implements the MySQL `mysql_native_password` handshake (the default) and
`caching_sha2_password` (MySQL 8's default plugin, opt-in via
`ELYRASQL_AUTH_PLUGIN=caching_sha2_password`). Passwords are never stored in
plaintext — only `SHA1(SHA1(password))`, the same digest MySQL keeps — and each
connection uses a fresh salt.

- **`mysql_native_password`** verifies the challenge/response against the stored
  digest without reconstructing the password. Works with every MySQL client.
- **`caching_sha2_password`** runs full authentication: over TLS the client
  sends the password (protected by the TLS channel); on a plaintext connection
  the client encrypts it with the server's RSA public key (RSA-OAEP). The
  recovered cleartext is checked against the same `SHA1(SHA1(password))` digest —
  still never persisted in the clear. Prefer TLS so no RSA is involved.

Configure users on the command line:

```bash
# a single admin user
elyrasql serve --user root --password s3cret

# multiple users with roles
elyrasql serve \
  --auth admin:adminpw:admin \
  --auth app:apppw:write \
  --auth analyst:ropw:read
```

!!! danger "Open mode"
    With no users configured, ElyraSQL accepts **any** login as `Admin`. This is
    for local development only.

    **Safe by default:** the server *refuses to start* in open mode when its
    listener is bound to a non-loopback address (e.g. `0.0.0.0`, a routable IP, or
    a hostname) — the common way to accidentally expose a credential-less database.
    To run anyway you must either configure accounts (`--user`/`--password` or
    `--auth USER:PASS:ROLE`), keep the bind on `localhost` (the default), or set
    `ELYRASQL_ALLOW_OPEN_AUTH=1` to explicitly override. The default
    `127.0.0.1:3307` bind is unaffected, so local development is unchanged.

    The **replication endpoint** is likewise guarded, and more strictly: it hands
    a full copy of the database to every connecting peer, so it is **refused
    entirely** (any bind address, loopback included) unless
    `ELYRASQL_CLUSTER_SECRET` is set or `ELYRASQL_ALLOW_OPEN_AUTH=1` explicitly
    opts in. Replication authentication is **mutual**: the replica proves
    knowledge of the secret, and the primary must prove it back before the
    replica applies any snapshot or write-set — a replica refuses to start
    without a secret (same override applies), so a spoofed primary cannot feed
    it fabricated data.

    A **replica's MySQL listener** is guarded the same way: `elyrasql replica`
    refuses to start without accounts (`--user`/`--password` or
    `--auth USER:PASS:ROLE`) unless `ELYRASQL_ALLOW_OPEN_AUTH=1` explicitly
    opts in — a credential-less replica would hand Admin access to its entire
    replicated data set to anyone who can reach the port.

    **Encrypting replication:** set `ELYRASQL_CLUSTER_TLS_CERT` + `_KEY` on the
    primary and `ELYRASQL_CLUSTER_TLS_CA` on the replica. The replica then verifies
    the primary's certificate (a mismatched cert is rejected — not accept-any), so
    the stream is confidential and the primary is authenticated, while the shared
    secret authenticates the replica (mutual authentication). The **Raft control
    plane** (leader election + AppendEntries) uses the same `ELYRASQL_CLUSTER_TLS_*`
    variables and is encrypted the same way — each node presents its certificate
    and verifies its peers' certificates, so a node that cannot verify its peers
    cannot join the cluster. All inter-node traffic (consensus + replication) is
    therefore encrypted when the cluster TLS variables are set.

## Roles

Privileges are hierarchical: `read` < `write` < `admin`. The engine enforces the
minimum privilege per statement.

| Role | May run |
|------|---------|
| `read` | `SELECT`, transactions, session commands |
| `write` | the above + `INSERT`, `UPDATE`, `DELETE` |
| `admin` | the above + DDL (`CREATE`, `DROP`, `ALTER`, `CREATE INDEX`) |

A denied statement returns an access-denied error and is not executed.

## Managing users with SQL

Besides the startup `--auth` flags (which define bootstrap accounts that always
work), accounts can be created at runtime and are **persisted in the database
file**, so they survive restarts:

```sql
CREATE USER 'app'@'%' IDENTIFIED BY 's3cret';   -- no privileges yet (USAGE)
GRANT SELECT ON *.* TO 'app';                         -- read every table
GRANT SELECT, INSERT, UPDATE, DELETE ON *.* TO 'app';  -- read and write
GRANT SELECT ON orders TO 'report';                   -- one table only
GRANT SELECT (id, total) ON orders TO 'auditor';      -- two columns only
GRANT ALL PRIVILEGES ON *.* TO 'admin_user';          -- promote to admin
REVOKE ALL PRIVILEGES ON *.* FROM 'app';              -- back to none
SET PASSWORD FOR 'app' = 'newsecret';
SHOW GRANTS FOR 'app';
SELECT * FROM information_schema.user_privileges;     -- everyone's, or your own
DROP USER 'app';
```

Notes and current limitations:

- New accounts start with **no privileges** (`USAGE`), as in MySQL: they can
  connect and run statements that touch no table, and read or write a table
  only once granted to. Accounts created before 1.12 have no stored privilege
  set and keep the global `SELECT` that was the default then; `REVOKE SELECT ON
  *.* FROM 'u'` brings one in line. Accounts configured at startup (`--auth`,
  `--user`) are governed by their configured tier.
- **Reads are checked per table**, in every statement that reads -- a `SELECT`
  and its subqueries and set operations, the source of an `INSERT ... SELECT`,
  the tables of an `UPDATE` or `DELETE` (including its own table when a `WHERE`
  or computed value reads it, as in MySQL). A table is readable with `SELECT`
  granted globally (`*.*`, `db.*`) or on that table, or -- for the granted
  columns only -- with column grants on it.
- **Global** grants track the individual privileges granted as a set, so
  `GRANT`/`REVOKE ON *.*` add/remove exactly the named privileges. Revoking one
  privilege no longer collapses the account: e.g. `REVOKE INSERT` from an admin
  keeps every other privilege. `SHOW GRANTS` lists the precise set.
- **DML privileges are enforced per action, per table.** `INSERT`, `UPDATE` and
  `DELETE` are checked individually against the target table's effective grant
  (global ∪ per-table ∪ role-inherited), so a user granted only `INSERT` cannot
  `UPDATE`/`DELETE`, and revoking one write privilege blocks *only* that action.
- **Changing tables** takes the privileges it takes in MySQL, on `*.*` or on
  the table, since 1.13.44: `ALTER` for `ALTER TABLE`, `INDEX` for
  `CREATE INDEX` and `DROP INDEX`, `DROP` for `DROP TABLE` and `TRUNCATE`,
  `ALTER` and `DROP` for dropping or truncating a partition, and `CREATE` for
  `CREATE TABLE` -- with `INSERT` for `CREATE TABLE ... AS SELECT`, `SELECT` on
  the source of `LIKE`, and `REFERENCES` on a table a foreign key refers to.
  **Grants of these made by an earlier version do not count** here: they had
  an effect on `RENAME TABLE` and materialized views only, and still have, and
  an upgrade gives no account new rights. Grant them again.
- Other administrative statements (triggers, `CREATE VIEW`, `BACKUP`, `LOAD
  DATA`, ...) are gated at the `admin` tier (`GRANT ALL`/`GRANT
  OPTION`/`SUPER`).
- `REVOKE ALL PRIVILEGES, GRANT OPTION FROM 'app'` takes every privilege from
  the account, on `*.*`, tables, columns and routines, since 1.13.44.
  Its roles stay, as in MySQL.
- **Stored procedures and functions** take `EXECUTE`, `CREATE ROUTINE` and
  `ALTER ROUTINE`, on `*.*` or, the first and the last, on one of them: `GRANT
  EXECUTE ON PROCEDURE p TO 'app'`. A routine runs with its definer's rights
  unless it says `SQL SECURITY INVOKER`: whoever may call it does what its
  definer may. Routines created before 1.13.42 are open to every
  account and run with the caller's rights; see [MySQL
  compatibility](mysql-compatibility.md#rights-of-stored-routines).
- **Scope:** `GRANT ... ON *.*` (or `db.*`) sets the account's **global**
  privileges; `GRANT ... ON <table>` (or `db.table`) is a **per-table** grant of
  exactly the named privileges on that table only (stored as a privilege set, so
  `REVOKE ... ON <table>` removes just those). `REVOKE ON <table>` removes a
  table grant.
- **Column grants** (`GRANT SELECT (a, b) ON t`) allow reading those columns of
  `t` through a plain single-table `SELECT`; `t` in a join, subquery, set
  operation or `INSERT ... SELECT` is refused, since which columns it reads
  there cannot be verified. With `SELECT` on `t` itself as well, `t` is fully
  readable, as in MySQL. With only a global `SELECT`, column grants still
  restrict `t` (stricter than MySQL, which would allow every column), because
  that is how accounts that had read access by default use them.
- `RENAME USER old TO new` moves the account with its password, lock, grants
  and roles, in one write. Its open sessions hold nothing from their next
  statement, as after `DROP USER`: log in under the new name.
- `SHOW GRANTS` lists column grants, and `REVOKE SELECT ON t` takes them away
  with the table's own `SELECT` (both since 1.13.46). Only `SELECT`
  can be granted on columns: `GRANT INSERT (a)`, which gave `SELECT` on `a`, is
  refused (1235).
- `WITH GRANT OPTION` is taken with `ALL PRIVILEGES` only, which has it: `GRANT
  OPTION` marks an administrator here. With less it is refused (1235) since
  1.13.46; it was ignored.
- `SHOW CREATE USER` shows a password's hash only to an account with both
  ADMIN and a global SELECT; an account sees its own as `<secret>`. For an
  account configured at startup (since 1.13.46; it was 1396) it is
  `<secret>` to everyone, and left out if there is no password.
- `mysql.user` lists the accounts there are: the stored ones and those
  configured at startup, which are at host `%`. Before 1.13.46 it
  always listed `root`, configured or not, and no other startup account. The
  `*_priv` columns are what the account itself holds. A server started without
  accounts takes a login by any name until the first account is created; until
  then it lists `root`, its own administrator, and the name you logged in by.
- **Who sees whose privileges.** `information_schema.USER_PRIVILEGES`,
  `TABLE_PRIVILEGES` and `COLUMN_PRIVILEGES` (since 1.13.46) list what
  `SHOW GRANTS` lists. As in MySQL, an account sees every account's rows if it
  may read the `mysql` schema -- here: with a global `SELECT`, its own or an
  active role's, or configured at startup -- and otherwise its own rows only,
  not those of its roles. A view shows its reader's rows; a stored program its
  definer's, unless it is `SQL SECURITY INVOKER`. A materialized view over them
  is refused (1235), since others would read what it stored.
- `DROP USER` purges the account's global, per-table, per-column, and role-
  membership grants, so recreating a user with the same name does not inherit
  stale privileges.
- Enforcement is deny-safe: a write/DDL statement whose target table can't be
  determined requires the **global** privilege. A multi-table `UPDATE` or
  `DELETE` takes `UPDATE` or `DELETE` on the tables it writes and `SELECT` on
  those it reads, `WITH` included (since 1.13.42; it took the global
  privilege). An alias does not decide: `DELETE FROM b USING a b JOIN ...`
  takes `DELETE` on `a`. In 1.13.41 it took `DELETE` on `b` and `SELECT` on
  `a`, so an account with those could delete from `a`.
- `SET GLOBAL` and `RESET PERSIST` take `ADMIN` (1227).
  `SHOW GRANTS` lists the global grant, each table and column grant and the roles
  granted; for an account configured at startup, what its role gives (since
  1.13.45; there was nothing). Without `FOR` it is the account's own
  grants (since 1.13.45; an account with global `SELECT` or `ADMIN`
  got every account's). Another account's take global `SELECT` (or `ADMIN`), and so do the `mysql` grant tables: `mysql.user`,
  `mysql.db`, `mysql.role_edges` and `mysql.default_roles` (1142 otherwise,
  as in MySQL; before this release any account could read `mysql.user` and
  `mysql.db` -- names and privileges, never a password hash, which
  `authentication_string` has never held).
- `REPLACE` takes `INSERT` and `DELETE`, and `INSERT ... ON DUPLICATE KEY
  UPDATE` takes `INSERT` and `UPDATE` on the table, as in MySQL, checked
  before any row is written (from 1.3.0 to 1.13.34, `INSERT` alone let both
  rewrite existing rows). An `ON DUPLICATE KEY UPDATE` that reads the row
  (`c = c + 1`, `VALUES(c)`) also takes `SELECT`.
- A refused privilege is MySQL's error: 1142 for a table, 1143 for a column,
  1227 for the account statements, 1044 / 1045 for `GRANT` on a database /
  globally, with MySQL's text.
- Accounts are `'user'@'host'`, as in MySQL: `'u'@'localhost'` and
  `'u'@'%'` are two accounts, each with its own password, privileges and
  roles, and a statement names one by its host (`%` when none is given;
  hosts are lower-cased). An account stored before accounts had hosts is
  `'u'@'%'`.
- **Login matching.** A login as `u` uses, of the accounts named `u`, the
  one with the most specific host that matches the client, as MySQL 8.4
  orders them: an IPv4 address, then a netmask (`10.0.0.0/255.0.0.0` or
  `10.0.0.0/8`; the wider later), then a name, then patterns by how late
  their first `%` or `_` comes (`127.0.0.%` before `127.%`), then `%`, then
  the empty host. Only that account's password is tried: a wrong one is
  refused even if a less specific account of the name would take it. The
  client is `localhost` (and its address) when it connects over the
  loopback (`127.0.0.0/8`, `::1`), as MySQL resolves it, and only its
  address otherwise -- ElyraSQL does no DNS lookups, as with MySQL's
  `skip_name_resolve`, so a name pattern such as `%.example.com` matches
  no remote client. **A proxy or tunnel on the server's machine** (an SSH
  tunnel, a local connection pooler, a sidecar) makes every client it
  forwards connect from the loopback: they all match `'u'@'localhost'`
  accounts, whatever their real address. Do not give `localhost` accounts
  more than such clients may have. If the account picked is locked
  (`ACCOUNT LOCK`, or a role), its password is checked and the right one
  refused with 3118, as in MySQL; if it is anonymous, the login is refused
  with 1045 -- never tried as another account. ElyraSQL creates no
  anonymous accounts (`CREATE USER ''`); a client sending an empty user
  name is always refused, and so are `--user ''` and `--auth ':pw'`. An
  account configured at startup (`--user`, `--auth`) matches any host and
  is looked up first, so `CREATE USER` and `CREATE ROLE` refuse its name
  (1235) -- a role by it would be granted to it -- and the server logs a
  warning at start for a stored user or role an earlier version let share
  it.
- A session only ever runs as the account its login verified: the server
  refuses (1045) a connection whose authentication set no account, whatever
  the protocol layer concluded.
- A view runs as the account its definer matches, as MySQL finds it: the
  account of the definer's name that a login from the definer's host would
  use. A definer that matches no account -- dropped, or never created --
  is refused (1449, or 1045 for an account that is no administrator), as in
  MySQL. Only a definer that is an account configured at startup reads
  everything -- and, on a server started with no account configured,
  `root` when no stored account matches it (ElyraSQL's own administrator,
  which procedures and triggers run as). On a server with `--user` or
  `--auth`, `root` is a name like any other.
- **A dropped account's open sessions hold nothing.** From their next
  statement they read and write no table and run no privileged statement;
  `SELECT 1` and `CURRENT_USER()` still answer. A session is bound to the
  account it logged in to: an account created again under the same name
  and host is another, and the old session holds nothing of it. MySQL
  keeps a dropped account's global privileges in its open sessions until
  they end, and gives them an account created again under the name;
  ElyraSQL does neither. (Until this version, such a session read every table,
  and one whose account had a global write privilege wrote every table.)
- With the password policy on, `IDENTIFIED WITH mysql_native_password AS
  ''` (and the hash of the empty password) is refused as `IDENTIFIED BY ''`
  is. The hash of a weak but non-empty password cannot be checked and is
  accepted.
- Account names with `::` in them, or ending in `:`, cannot be created:
  their grants would be stored under keys another account's can be read
  as. The server logs a warning at start for any such account an earlier
  version created.
- Downgrading below the version that introduced accounts with hosts is
  unsafe once an account at a host other than `%`, a locked account, or a
  view whose definer is such an account exists: older versions ignore
  locks and read such a view as having no stored definer, which reads
  everything.
- An account holds its own privileges only. MySQL also applies database,
  table and column grants by user name and client host, so its
  `'u'@'localhost'` reads a table granted to `'u'@'%'`; ElyraSQL does not.
- Passwords are stored only as `SHA1(SHA1(password))`.
- A privilege change takes effect on the account's **next statement**, on every
  connection -- replicas included -- for `SELECT`, `INSERT`, `UPDATE`,
  `DELETE`, table and column grants, privileges granted to or revoked from
  an active role, and a role revoked. A role *granted* to a connected
  account is not active on that connection until `SET ROLE` or a new login,
  as in MySQL. The tier the account itself
  had when it logged in (its own `ADMIN`, for instance) holds for that
  connection until it reconnects, as MySQL keeps global privileges for a
  connected client -- unless the account is dropped, which ends them at
  once.
- A user granted a role holds the role's privileges as their own -- in every
  statement (`CREATE PROCEDURE`, `RENAME TABLE`, `GRANT`, `BACKUP` included),
  for the connection slot reserved for administrators, and for `COM_DEBUG`.
  Every role granted at login is active (`activate_all_roles_on_login` is
  `ON`); `SET ROLE` changes that for the session -- `SET ROLE NONE` leaves the
  account's own privileges alone, `SET ROLE ALL` activates the roles granted
  now -- and `SET DEFAULT ROLE` sets what `SET ROLE DEFAULT` activates.
  `COM_RESET_CONNECTION` keeps the active roles; `COM_CHANGE_USER` is a new
  login. An account sets its own default roles; another's takes
  `ADMIN`.
- On a replica or a cluster follower every connection is capped at **read**,
  and no grant -- the account's own or a role's -- lifts it past that.
- Managing users requires the **admin** privilege. Creating the first account
  (in an otherwise open/dev server) turns authentication on for subsequent
  connections — keep a bootstrap `--auth` admin so you don't lock yourself out.

## TLS

Provide a PEM certificate and key to enable TLS (rustls 0.23). Clients that
request SSL are upgraded to an encrypted connection; others continue in
plaintext. The key exchange is P-384, X25519 or P-256, the first of them that the
client has; there is no post-quantum key exchange.

```bash
elyrasql serve --tls-cert server.crt --tls-key server.key
```

Generate a self-signed certificate for testing. rustls requires an X.509 **v3**
certificate, so include a `subjectAltName` (a bare `-subj` alone produces a v1
certificate rustls will reject):

```bash
openssl req -x509 -newkey rsa:2048 -nodes -days 365 \
  -keyout server.key -out server.crt -subj "/CN=localhost" \
  -addext "subjectAltName=DNS:localhost,IP:127.0.0.1"
```

```bash
mysql -h 127.0.0.1 -P 3307 -u root -p --ssl-mode=REQUIRED
```

## Resource limits (denial-of-service)

ElyraSQL bounds the recursion an untrusted query can trigger, so a single hostile
statement cannot exhaust the worker-thread stack and abort the process:

- **Expression depth.** Deeply-nested expressions of any shape — arithmetic/
  boolean/bitwise chains (`1+1+1...`, huge `OR` chains), parentheses and function
  nesting, JSON `->`/`->>` chains, and postfix subscript/call chains
  (`x[0][0]...`) — are rejected with a normal SQL error *before* parsing, so they
  can never build a deep AST that overflows the stack. The ceiling is
  `ELYRASQL_MAX_EXPR_DEPTH` (default 2000, clamped 64..5000); the effective
  expression-nesting limit is the smaller of it and what the calling thread's
  stack can hold, so a deep expression is refused rather than aborting the
  process on a small stack (an `elyra-embed` host thread or a test thread — the
  16 MiB server workers keep the full ceiling). Wide-but-shallow queries (long
  `IN` lists, large multi-row `INSERT`s, multi-statement batches) are unaffected.
- **JSON nesting.** JSON documents are parsed to a maximum nesting depth of 200
  (both on write and when read by JSON functions); a deeper document is treated as
  invalid JSON rather than crashing.
- Other resource bounds: `ELYRASQL_TXN_MAX_BYTES` (uncommitted transaction size),
  `ELYRASQL_SORT_MAX_ROWS` / `ELYRASQL_GROUP_MAX_GROUPS` (spill thresholds),
  `ELYRASQL_MAX_FRAME_MB` (max network/binlog/spill frame). See
  [Configuration](configuration.md).

To report a vulnerability, use GitHub's private vulnerability reporting on the
repository (Security tab); see `SECURITY.md`.

## Hardening checklist

- [ ] Configure `--user`/`--password` or `--auth` (never run open in production).
- [ ] Enable TLS with a real certificate.
- [ ] Bind to a private interface or firewall the port; only bind `0.0.0.0`
      when intended.
- [ ] Run under the dedicated `elyrasql` system user (the systemd unit does).
- [ ] Grant each application the least privilege it needs.

# Backup & Restore

ElyraSQL stores everything in a single file, which makes backups simple: a
complete, consistent copy of that file *is* the backup. There are two ways to
produce one.

## Hot backup (server running)

Run the SQL command while the server is serving. It copies the whole database
from a consistent point-in-time snapshot without blocking writers:

```sql
BACKUP TO '/var/backups/elyra-2026-07-09.edb';
```

- Requires the **admin** privilege.
- The target file must not already exist (ElyraSQL refuses to overwrite).
- The result reports the number of key/value records copied.
- Because it reads from an MVCC snapshot, concurrent writes during the backup
  are simply not included — the copy is a clean point-in-time image.

The produced file is itself a normal ElyraSQL database. Point a server at it to
inspect or use it directly:

```bash
elyrasql serve --data /var/backups/elyra-2026-07-09.edb --listen 127.0.0.1:3308
```

## Offline backup and restore (server stopped)

When the server is **not** running against the file, use the CLI. (redb takes
an exclusive lock on the open file, so offline tools require the server to be
stopped.)

```bash
# Back up
elyrasql backup --data /var/lib/elyrasql/elyra.edb --out /var/backups/elyra.edb

# Restore into place (refuses to overwrite unless --force)
elyrasql restore --input /var/backups/elyra.edb --data /var/lib/elyrasql/elyra.edb --force
```

`restore` copies the backup next to the target, checks that the copy opens as
an ElyraSQL database, and then renames it over the target. The backup file is
only read, so a read-only backup restores too. A target that a running server
has open is refused: stop the server first.

A backup made by an older version restores into a newer one, which converts it.
The other way round does not work across the change of file format between
1.13 and 1.14: see [Installation](installation.md).

## Restoring a hot backup

A file produced by `BACKUP TO` is complete, so restoring is just putting it in
place while the server is stopped:

```bash
systemctl stop elyrasql
cp /var/backups/elyra-2026-07-09.edb /var/lib/elyrasql/elyra.edb
systemctl start elyrasql
```

## With Docker

The paths in `BACKUP TO`, `--data` and `--out` are paths inside the container,
and the server runs there as a user that is not root. The data volume,
`/var/lib/elyrasql`, is a place it can write to, so put the backup there and
copy it out afterwards. The commands below assume a container named `elyrasql`
with the volume `elyra-data`, as in [Deployment](deployment.md#docker).

While the server is running, connect and run:

```sql
BACKUP TO '/var/lib/elyrasql/backup.edb';
```

With the server stopped, run `backup` from **the image the container uses**. A
newer image would convert the database file before it copies it, which is not
what you want from a backup taken before an upgrade:

```bash
IMAGE=$(docker inspect -f '{{.Image}}' elyrasql)
docker stop elyrasql
docker run --rm -v elyra-data:/var/lib/elyrasql "$IMAGE" \
  backup --out /var/lib/elyrasql/backup.edb
docker start elyrasql
```

Either way, copy the file out: a backup in the same volume is lost with it.
The image has no shell to delete the file with, so the last command borrows one:

```bash
docker cp elyrasql:/var/lib/elyrasql/backup.edb ./backup.edb
docker run --rm -v elyra-data:/data alpine rm /data/backup.edb
```

To restore, mount the folder that holds the backup. The server's user has to be
able to read both the folder and the file:

```bash
IMAGE=$(docker inspect -f '{{.Image}}' elyrasql)
docker stop elyrasql
docker run --rm -v elyra-data:/var/lib/elyrasql -v "$PWD":/backup:ro "$IMAGE" \
  restore --input /backup/backup.edb --force
docker start elyrasql
```

To go back to an older version after an upgrade, set `IMAGE` to the older image
instead, and create the container again from it rather than starting the old one.

!!! note "`Permission denied` when backing up to another volume or folder"

    A new volume mounted at a path such as `/backup` belongs to root, and a
    folder on the host to whoever made it, so the server's user cannot write
    there. Add `--user 0` to the `docker run` that makes the **backup**. Leave it
    out of the one that restores: the database file would then belong to root,
    and the server could not open it.

## Recommended routine

- Schedule a periodic `BACKUP TO` (e.g. via a cron job that connects and runs
  the command) to a timestamped path, then move it off-host.
- Keep several generations; the files compress well.
- Test restores regularly by starting a throwaway server against a backup.

## Point-in-time recovery (binlog)

Enable the binary log to record every committed write-set for point-in-time
recovery. `--binlog` is a **directory** of rotating segment files
(`binlog.000001`, ...):

```bash
elyrasql serve --data elyra.edb --binlog /var/lib/elyrasql/binlog
```

Segments rotate at `ELYRASQL_BINLOG_SEGMENT_MB` (default 128 MB). Inspect and
prune them with SQL:

```sql
SHOW BINARY LOGS;                       -- Log_name, File_size
PURGE BINARY LOGS TO 'binlog.000010';   -- delete segments before this one
```

Prune segments that predate your most recent full backup. The segment the
server is writing to is never deleted, even when the name given is past it.

### Durability

The binlog never holds less than the database. Each group commit is written to
the binlog **before** it is committed to the data file, and is durable no later
than it:

- With `ELYRASQL_SYNC=full` (the default) the binlog is fsynced before the
  commit is acknowledged, and serves as the write-ahead log. The data file
  is then flushed in the background, so a commit still costs one fsync, not
  two. After a crash, records the data file is missing are replayed from the
  binlog at the next start, before any connection is accepted.
- With `ELYRASQL_SYNC=normal` the binlog is fsynced by the background flush,
  right before the data file. A crash of the process loses nothing -- the
  binlog's writes are with the operating system, and are replayed -- and a
  crash of the machine loses the commits since the last flush, as in that
  mode without a binlog.

Every record carries a CRC32. A partial record left by a crash at the end of
the newest segment is cut off at the next start. Damage anywhere else is
reported as an error, not skipped. Segments written before 1.12.18 have no
checksums and are still read.

Keep the binlog directory on storage as reliable as the data file. With the
default durability it holds the most recent commits until the next flush, up to
`ELYRASQL_SYNC_INTERVAL_MS`. `PURGE BINARY LOGS` flushes the data file first.

Each record carries an LSN and a millisecond timestamp. Because write-sets are
absolute key/value changes, replaying the log in order onto a base is
idempotent. To recover:

```bash
# 1. Restore the most recent full backup (or start from an empty file).
elyrasql restore --input /var/backups/elyra.edb --data /var/lib/elyrasql/recovered.edb

# 2. Replay the binlog up to the desired point (LSN or timestamp).
elyrasql binlog-replay --data recovered.edb --binlog /var/lib/elyrasql/binlog --until-time-ms 1783619354469
# or --until-lsn 421   (omit both to replay everything)
```

A backup of a server with a binlog records the last LSN it holds, and replay
starts after it; it records how far it got the same way, so a second replay
carries on from there. A binlog that no longer holds the records right after
the database's (its segments purged past the backup) is refused rather than
applied over the gap.

Replaying the whole binlog onto an empty file also reconstructs the full state
from genesis. Combine periodic full backups with a continuous binlog for
recovery to any moment.

After a replay that stopped before the end of the binlog, start the recovered
database with a new, empty binlog directory, and keep the old one elsewhere:

```bash
mv /var/lib/elyrasql/binlog /var/lib/elyrasql/binlog-before-recovery
elyrasql serve --data recovered.edb --binlog /var/lib/elyrasql/binlog
```

Started on the old binlog, the server refuses to start, as it would apply the
records the recovery left out. It refuses too when its binlog has no records
right after the ones the database holds.

!!! note "Not yet available"
    There is no incremental (block-level) backup. See
    [Limitations](limitations.md).

## Dumping with mysqldump

MySQL 8.4's `mysqldump` dumps an ElyraSQL database as it dumps a MySQL one,
and the dump restores into ElyraSQL or into MySQL:

```bash
mysqldump -h elyrasql.example.com -P 3307 -u root -p \
  --routines --triggers --single-transaction --set-gtid-purged=OFF \
  elyra > elyra.sql

# Into ElyraSQL, or into MySQL.
mysql -h elyrasql.example.com -P 3307 -u root -p elyra < elyra.sql
```

Tables and their rows (`BLOB` values included), indexes, foreign keys, `CHECK`
constraints, generated columns, partitioning, views (with their definer and
`SQL SECURITY`), triggers and stored procedures (with their parameter types)
come back as they were. A database that has been through `ANALYZE TABLE` has
its statistics collected again on restore: mysqldump writes them as `ANALYZE
TABLE ... UPDATE HISTOGRAM`, which ElyraSQL runs as `ANALYZE TABLE`. This was
checked with MySQL 8.4's `mysqldump`: a dump restored into an empty ElyraSQL
dumps again to the same file, and restores into MySQL 8.4 with the same rows.

`--single-transaction` dumps from one snapshot without blocking anyone.
`--lock-all-tables` works too: its `FLUSH TABLES WITH READ LOCK` takes a read
lock on every table until the dump ends, so writes to them wait, though a table
created meanwhile is not locked. `--databases elyra`, `--hex-blob`,
`--no-data`, `--compact` and `--skip-opt` work as they do against MySQL.

Things to know:

- **Name the database; do not use `--all-databases`.** mysqldump holds back
  every database it lists until it has seen one named `mysql`, which ElyraSQL
  does not have, so the dump comes out empty -- and mysqldump reports success.
- **`--add-drop-database` does not restore into ElyraSQL.** The dump then opens
  with `DROP DATABASE`, which ElyraSQL refuses for its single database.
- **A procedure created before 1.12.9 is dumped without its parameter types**,
  which were not recorded until then. ElyraSQL reads it back; MySQL does not.
  Drop and create it again to record them.
- **Triggers and routines are dumped with their definer** and `sql_mode`. The
  definer has to be an account where the dump is restored: without it, a call,
  and every write to a table with such a trigger, is 1449. The dump has no
  accounts and no grants: give `EXECUTE` again to those who call the routines.
  Routines from before 1.13.42 are dumped with `SQL SECURITY INVOKER`
  and ``DEFINER=`root`@`%` ``, which is how they run.
- **Into MySQL:** a `DATETIME` column declared without fractional seconds keeps
  them in ElyraSQL, and MySQL rounds them away on restore.

## Importing a MySQL dump

A `mysqldump` of one MySQL database restores into ElyraSQL with the `mysql`
client:

```bash
# On the MySQL side: one database.
mysqldump --routines --triggers --single-transaction --set-gtid-purged=OFF \
  shop > shop.sql

# Into ElyraSQL.
mysql -h elyrasql.example.com -P 3307 -u root -p elyra < shop.sql
```

Tables, rows, indexes, foreign keys, views (with their definer and `SQL
SECURITY`), triggers, stored procedures and functions arrive as they were; this was
checked with MySQL 8.4's `mysqldump`. The dump's version comments
(`/*!50001 ... */`) and session settings run as they do in MySQL.

`BLOB` values, which mysqldump writes as `_binary '...'` with their bytes as
they are, arrive byte for byte. With `--databases`, the dump's `CREATE DATABASE
IF NOT EXISTS ... DEFAULT CHARACTER SET ...` is accepted and changes nothing,
as in MySQL for a database that exists.

Stored functions are restored since 1.13.39. Earlier versions stop
at the first `CREATE FUNCTION` of a dump made with `--routines`.

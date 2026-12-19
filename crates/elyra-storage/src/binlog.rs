//! Append-only binary log for point-in-time recovery, stored as rotating
//! segment files in a directory (`binlog.000001`, `binlog.000002`, ...).
//!
//! Every committed write-set is appended as an ordered, length-prefixed record
//! `(lsn, timestamp_ms, puts, deletes)`. Replaying the segments in order onto a
//! base (an empty database or a restored backup) is idempotent and reconstructs
//! the exact state as of any chosen LSN or timestamp. Old segments can be pruned
//! once they are covered by a newer base backup.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use elyra_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::Db;

/// One committed write-set as stored in the binlog.
#[derive(Serialize, Deserialize)]
pub struct BinlogRecord {
    pub lsn: u64,
    pub ts_ms: u64,
    pub puts: Vec<(Vec<u8>, Vec<u8>)>,
    pub deletes: Vec<Vec<u8>>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn segment_name(seq: u64) -> String {
    format!("binlog.{seq:06}")
}

/// Parse a `binlog.NNNNNN` file name into its sequence number.
fn parse_seq(name: &str) -> Option<u64> {
    name.strip_prefix("binlog.").and_then(|s| s.parse().ok())
}

/// Sorted sequence numbers of the segments present in `dir`.
fn list_seqs(dir: &Path) -> Result<Vec<u64>> {
    let mut seqs = Vec::new();
    if dir.exists() {
        for entry in std::fs::read_dir(dir).map_err(Error::Io)? {
            let entry = entry.map_err(Error::Io)?;
            if let Some(seq) = entry.file_name().to_str().and_then(parse_seq) {
                seqs.push(seq);
            }
        }
    }
    seqs.sort_unstable();
    Ok(seqs)
}

fn segment_max_bytes() -> u64 {
    use std::sync::OnceLock;
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| {
        let mb = std::env::var("ELYRASQL_BINLOG_SEGMENT_MB")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|m| *m > 0)
            .unwrap_or(128);
        mb * 1024 * 1024
    })
}

/// Starts every segment written since 1.12.18. Its records carry a CRC32 of
/// the payload: `[len u32][crc32 u32][payload]`. A segment without it is the
/// original format, `[len u32][payload]`, and is still read. The magic cannot be
/// mistaken for an original record: read as a length it is far past any frame.
const SEGMENT_MAGIC: &[u8; 8] = b"ELYBLOG2";

/// A record to append, borrowed: `(lsn, puts, deletes)`.
pub type RecordRef<'a> = (u64, &'a [(Vec<u8>, Vec<u8>)], &'a [Vec<u8>]);

/// Where a group of records starts, so a group whose data commit failed can be
/// taken back out of the binlog.
#[derive(Clone, Copy, Debug)]
pub struct GroupMark {
    size: u64,
}

/// Append-only binlog writer, owned by the single writer thread.
///
/// A group of records is written before the database commit that holds the
/// same write-sets (see `Db`'s writer), and is durable no later than it, so
/// the binlog on disk always holds at least what the database does: a crash
/// between the two leaves records the database lacks, which [`crate::Db`]
/// replays at the next open, never the reverse.
///
/// With per-commit durability each group is fsynced before its commit. With
/// relaxed durability the database is made durable only by a periodic flush,
/// so the binlog is fsynced there instead, just before it (see
/// [`BinlogSync`]). Opens a fresh segment on start and moves to a new one
/// once a segment passes the size cap.
pub struct BinlogWriter {
    dir: PathBuf,
    seq: u64,
    file: File,
    size: u64,
    segment_max: u64,
    sync_each_group: bool,
    shared: BinlogSync,
}

/// The binlog's durability point under relaxed durability, shared by the
/// writer and the periodic flush.
///
/// The flush must make the binlog durable before the database: if the writer
/// committed a group in between, the database would hold it durably and the
/// binlog not. So the writer holds [`BinlogSync::hold`] across logging and
/// committing a group, and the flush holds it across syncing the binlog and
/// flushing the database.
#[derive(Clone)]
pub struct BinlogSync {
    current: std::sync::Arc<std::sync::Mutex<File>>,
}

impl BinlogSync {
    /// Exclude the other side (see the type's docs) while the guard lives.
    pub fn hold(&self) -> std::sync::MutexGuard<'_, File> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Make the binlog durable, then run `make_database_durable`, with the
    /// writer held off in between.
    pub fn durable_then<T>(&self, make_database_durable: impl FnOnce() -> Result<T>) -> Result<T> {
        let file = self.hold();
        file.sync_data().map_err(Error::Io)?;
        make_database_durable()
    }
}

impl BinlogWriter {
    /// Open the binlog in `dir`. `sync_each_group` fsyncs every group before
    /// its commit (per-commit durability); otherwise the owner must make it
    /// durable through [`BinlogWriter::sync_handle`] before the database.
    pub fn open(dir: impl AsRef<Path>, sync_each_group: bool) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir).map_err(Error::Io)?;
        let seqs = list_seqs(&dir)?;
        // A crash mid-append leaves a partial record at the end of the newest
        // segment; nothing after it was acknowledged, so it is cut off.
        if let Some(&last) = seqs.last() {
            repair_tail(&dir.join(segment_name(last)))?;
        }
        let seq = seqs.last().copied().unwrap_or(0) + 1;
        let (file, size) = new_segment(&dir, seq)?;
        let shared = BinlogSync {
            current: std::sync::Arc::new(std::sync::Mutex::new(
                file.try_clone().map_err(Error::Io)?,
            )),
        };
        Ok(BinlogWriter {
            dir,
            seq,
            file,
            size,
            segment_max: segment_max_bytes(),
            sync_each_group,
            shared,
        })
    }

    /// The durability point for relaxed durability (see [`BinlogSync`]).
    pub fn sync_handle(&self) -> BinlogSync {
        self.shared.clone()
    }

    /// Durably append one group of records (`(lsn, puts, deletes)`, in LSN
    /// order): one write and one fsync for the group. Returns where it started.
    pub fn append_group(&mut self, records: &[RecordRef<'_>]) -> Result<GroupMark> {
        // A segment holds at least one group, however large.
        if self.size > SEGMENT_MAGIC.len() as u64 && self.size >= self.segment_max {
            // The segment being left is made durable first: from here on only
            // the new one is synced.
            self.file.sync_data().map_err(Error::Io)?;
            let (file, size) = new_segment(&self.dir, self.seq + 1)?;
            *self.shared.hold() = file.try_clone().map_err(Error::Io)?;
            self.seq += 1;
            self.file = file;
            self.size = size;
        }
        let ts_ms = now_ms();
        let mut buf = Vec::new();
        for (lsn, puts, deletes) in records {
            let rec = BinlogRecord {
                lsn: *lsn,
                ts_ms,
                puts: puts.to_vec(),
                deletes: deletes.to_vec(),
            };
            let payload = bincode::serialize(&rec).map_err(|e| Error::Storage(e.to_string()))?;
            let len = u32::try_from(payload.len())
                .map_err(|_| Error::Storage("binlog record over 4 GiB".into()))?;
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(&crc32fast::hash(&payload).to_le_bytes());
            buf.extend_from_slice(&payload);
        }
        let mark = GroupMark { size: self.size };
        let written = self.file.write_all(&buf).and_then(|()| {
            if self.sync_each_group {
                self.file.sync_data()
            } else {
                Ok(())
            }
        });
        if let Err(e) = written {
            // Leave no partial group behind for a reader to stop at.
            let _ = self.undo(mark);
            return Err(Error::Io(e));
        }
        self.size += buf.len() as u64;
        Ok(mark)
    }

    /// Take the group appended at `mark` back out: its database commit failed,
    /// so it never happened.
    pub fn undo(&mut self, mark: GroupMark) -> Result<()> {
        self.file.set_len(mark.size).map_err(Error::Io)?;
        self.file.sync_data().map_err(Error::Io)?;
        self.size = mark.size;
        Ok(())
    }
}

/// Create segment `seq` with its header, durable together with its directory
/// entry. Returns the file, positioned for appending, and its size.
fn new_segment(dir: &Path, seq: u64) -> Result<(File, u64)> {
    let mut file = File::options()
        .create(true)
        .append(true)
        .open(dir.join(segment_name(seq)))
        .map_err(Error::Io)?;
    file.write_all(SEGMENT_MAGIC).map_err(Error::Io)?;
    file.sync_all().map_err(Error::Io)?;
    sync_dir(dir)?;
    Ok((file, SEGMENT_MAGIC.len() as u64))
}

fn sync_dir(dir: &Path) -> Result<()> {
    // Directories cannot be opened for syncing on every platform; where they
    // can, this makes a new segment's name durable.
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Truncate a segment after its last complete, intact record.
fn repair_tail(path: &Path) -> Result<()> {
    let read = read_segment(path)?;
    if let Some(cut) = read.torn_at {
        let len = std::fs::metadata(path).map_err(Error::Io)?.len();
        tracing::warn!(
            segment = %path.display(),
            dropped_bytes = len - cut,
            "binlog ended in a partial record (an interrupted write); truncating it"
        );
        let f = File::options().write(true).open(path).map_err(Error::Io)?;
        f.set_len(cut).map_err(Error::Io)?;
        f.sync_all().map_err(Error::Io)?;
    }
    Ok(())
}

/// The records of one segment, and where they stop if the segment does not end
/// cleanly.
struct SegmentRead {
    records: Vec<BinlogRecord>,
    /// Offset of a partial or damaged record at the end of the file. Only the
    /// newest segment can have one -- the writer may be mid-append, or crashed
    /// there -- so callers treat it as the end of the log there and as damage
    /// anywhere else.
    torn_at: Option<u64>,
}

/// Read every record of one segment, in either format.
fn read_segment(path: &Path) -> Result<SegmentRead> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(Error::Io)?
        .read_to_end(&mut bytes)
        .map_err(Error::Io)?;
    let checked = bytes.starts_with(SEGMENT_MAGIC);
    let mut pos = if checked { SEGMENT_MAGIC.len() } else { 0 };
    let header = if checked { 8 } else { 4 };
    let mut records = Vec::new();
    while pos < bytes.len() {
        let torn = SegmentRead {
            records: Vec::new(),
            torn_at: Some(pos as u64),
        };
        if bytes.len() - pos < header {
            return Ok(SegmentRead { records, ..torn });
        }
        let n = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        if n > elyra_core::max_frame_bytes() || bytes.len() - pos - header < n {
            return Ok(SegmentRead { records, ..torn });
        }
        let payload = &bytes[pos + header..pos + header + n];
        if checked {
            let crc = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap());
            if crc32fast::hash(payload) != crc {
                return Ok(SegmentRead { records, ..torn });
            }
        }
        match bincode::deserialize(payload) {
            Ok(rec) => records.push(rec),
            Err(_) => return Ok(SegmentRead { records, ..torn }),
        }
        pos += header + n;
    }
    Ok(SegmentRead {
        records,
        torn_at: None,
    })
}

/// `(segment_name, size_bytes)` for every segment, in order (for
/// `SHOW BINARY LOGS`).
pub fn list_segments(dir: impl AsRef<Path>) -> Result<Vec<(String, u64)>> {
    let dir = dir.as_ref();
    let mut out = Vec::new();
    for seq in list_seqs(dir)? {
        let name = segment_name(seq);
        let size = std::fs::metadata(dir.join(&name))
            .map(|m| m.len())
            .unwrap_or(0);
        out.push((name, size));
    }
    Ok(out)
}

/// Delete every segment strictly before `to` (e.g. `binlog.000004`), but
/// never the newest. Returns the number of segments removed.
///
/// The newest segment is the one the server is appending to. A name past it
/// used to delete it too: the server went on writing into the deleted file,
/// so every later commit was missing from the binlog -- from replicas catching
/// up and from point-in-time recovery -- and the next start found none of them.
pub fn purge(dir: impl AsRef<Path>, to: &str) -> Result<u64> {
    let dir = dir.as_ref();
    let boundary =
        parse_seq(to).ok_or_else(|| Error::Query(format!("invalid binlog name: {to}")))?;
    let seqs = list_seqs(dir)?;
    let newest = seqs.last().copied();
    let mut removed = 0;
    for seq in seqs {
        if seq < boundary && Some(seq) != newest {
            std::fs::remove_file(dir.join(segment_name(seq))).map_err(Error::Io)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// The smallest LSN still available in the binlog (the start of the oldest
/// segment), or `None` if the binlog is empty.
pub fn earliest_lsn(dir: impl AsRef<Path>) -> Result<Option<u64>> {
    let dir = dir.as_ref();
    for seq in list_seqs(dir)? {
        if let Some(first) = read_segment(&dir.join(segment_name(seq)))?.records.first() {
            return Ok(Some(first.lsn));
        }
    }
    Ok(None)
}

/// The highest LSN recorded in the binlog (0 if empty). Used to make the LSN
/// counter monotonic across primary restarts.
///
/// Searches back from the newest segment: every start opens a fresh one, so
/// the newest is often empty, and reading only it put the counter back to 0
/// after two restarts without a write.
pub fn max_lsn(dir: impl AsRef<Path>) -> Result<u64> {
    let dir = dir.as_ref();
    for seq in list_seqs(dir)?.into_iter().rev() {
        if let Some(rec) = read_segment(&dir.join(segment_name(seq)))?.records.last() {
            return Ok(rec.lsn);
        }
    }
    Ok(0)
}

/// Collect binlog records with `after_lsn < lsn <= up_to_lsn`, in order. Used to
/// stream an incremental catch-up to a reconnecting replica, and to recover
/// write-sets the binlog holds and the database does not.
pub fn read_since(
    dir: impl AsRef<Path>,
    after_lsn: u64,
    up_to_lsn: u64,
) -> Result<Vec<BinlogRecord>> {
    // Newest segment first, back to the one that holds the first record
    // needed. Every segment used to be read, so a replica's short catch-up or
    // a restart's recovery read the whole binlog into memory to keep its end.
    let dir = dir.as_ref();
    let seqs = list_seqs(dir)?;
    let mut parts = Vec::new();
    for (i, seq) in seqs.iter().enumerate().rev() {
        let path = dir.join(segment_name(*seq));
        let read = read_segment(&path)?;
        if let Some(at) = read.torn_at {
            if i + 1 != seqs.len() {
                return Err(Error::Storage(format!(
                    "binlog segment {} is damaged at byte {at}",
                    path.display()
                )));
            }
        }
        let starts_in_time = read
            .records
            .first()
            .is_some_and(|rec| rec.lsn <= after_lsn.saturating_add(1));
        parts.push(read.records);
        if starts_in_time {
            break;
        }
    }
    Ok(parts
        .into_iter()
        .rev()
        .flatten()
        .filter(|rec| rec.lsn > after_lsn && rec.lsn <= up_to_lsn)
        .collect())
}

/// Records replayed per transaction.
const REPLAY_BATCH: usize = 1000;

/// Apply write-sets in order in one transaction, with the LSN of the last
/// one (see [`crate::BINLOG_LSN_KEY`]), blocking on the async commit (used by
/// the offline replay tool).
fn apply_batch(db: &Db, batch: Vec<crate::WriteOp>, last: Option<u64>) -> Result<()> {
    let meta = last
        .map(|lsn| (crate::BINLOG_LSN_KEY.to_vec(), lsn.to_le_bytes().to_vec()))
        .into_iter()
        .collect();
    let results = tokio::runtime::Handle::current().block_on(db.apply_ordered(batch, meta))?;
    results.into_iter().collect()
}

/// The LSN stored under `key` in `db`, if any.
async fn stored_lsn(db: &Db, key: &[u8]) -> Result<Option<u64>> {
    Ok(db
        .get(key.to_vec())
        .await?
        .filter(|v| v.len() == 8)
        .map(|v| u64::from_le_bytes(v[..8].try_into().unwrap())))
}

/// Replay the segments in `dir` in order onto `db`, up to `until_lsn` and/or
/// `until_ts`. Returns the number of records applied.
///
/// Starts after the last record `db` holds (see [`crate::BINLOG_LSN_KEY`]),
/// which a backup of a server with a binlog records, and records how far it
/// got the same way. Every record used to be applied from the first one on,
/// and nothing recorded: a backup was rolled over its own history again, and
/// a server started on the result with `--binlog` found the database at the
/// backup's LSN and applied the rest of the binlog -- past the point the
/// recovery stopped at, the bad statement it was stopping short of included.
/// When it stops short of the binlog's end it marks the database so (see
/// [`crate::BINLOG_STOP_KEY`]), and such a server refuses to start on this
/// binlog instead of applying what was left out.
pub async fn replay(
    dir: impl AsRef<Path>,
    db: &Db,
    until_lsn: Option<u64>,
    until_ts: Option<u64>,
) -> Result<u64> {
    let dirp = dir.as_ref().to_path_buf();
    let held = stored_lsn(db, crate::BINLOG_LSN_KEY).await?;
    if let (Some(held), Some(until)) = (held, until_lsn) {
        if held > until {
            return Err(Error::Storage(format!(
                "the database already holds the binlog up to LSN {held}, past LSN {until}; \
                 replay onto an older backup"
            )));
        }
    }
    let target = db.clone();
    // Run the blocking file IO + apply on a blocking thread.
    // A segment at a time, applied in batches: the whole binlog used to be
    // read into memory first, then applied one commit -- one sync -- per
    // record.
    let (applied, last, stopped) = tokio::task::spawn_blocking(move || {
        let seqs = list_seqs(&dirp)?;
        let mut applied = 0u64;
        let mut batch = Vec::with_capacity(REPLAY_BATCH);
        // The LSN the database holds once the batch is applied, recorded with
        // it; the next record must follow it.
        let mut last = held;
        let mut stopped = false;
        'segments: for (i, seq) in seqs.iter().enumerate() {
            let path = dirp.join(segment_name(*seq));
            let read = read_segment(&path)?;
            if let Some(at) = read.torn_at {
                if i + 1 != seqs.len() {
                    return Err(Error::Storage(format!(
                        "binlog segment {} is damaged at byte {at}",
                        path.display()
                    )));
                }
            }
            for rec in read.records {
                if last.is_some_and(|l| rec.lsn <= l) {
                    continue;
                }
                if until_lsn.is_some_and(|l| rec.lsn > l) || until_ts.is_some_and(|t| rec.ts_ms > t)
                {
                    stopped = true;
                    break 'segments;
                }
                // A record missing in between (segments purged past the
                // backup, or one deleted from the middle) cannot be skipped:
                // what follows it builds on it.
                if let Some(l) = last.filter(|&l| rec.lsn != l + 1) {
                    return Err(Error::Storage(format!(
                        "the binlog has no records {}..{} between the database's LSN {l} and \
                         its next record; replay onto an older backup",
                        l + 1,
                        rec.lsn - 1
                    )));
                }
                last = Some(rec.lsn);
                batch.push(crate::WriteOp::Plain {
                    puts: rec.puts,
                    deletes: rec.deletes,
                });
                applied += 1;
                if batch.len() == REPLAY_BATCH {
                    apply_batch(&target, std::mem::take(&mut batch), last)?;
                }
            }
        }
        if !batch.is_empty() {
            apply_batch(&target, batch, last)?;
        }
        Ok::<_, Error>((applied, last, stopped))
    })
    .await
    .map_err(|e| Error::Storage(format!("replay task failed: {e}")))??;
    let stop = crate::BINLOG_STOP_KEY.to_vec();
    if stopped {
        let at = last.unwrap_or(0).to_le_bytes().to_vec();
        let held = (crate::BINLOG_LSN_KEY.to_vec(), at.clone());
        db.commit(vec![held, (stop, at)], vec![]).await?;
    } else {
        db.commit(vec![], vec![stop]).await?;
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    //! The binlog must hold every committed write-set, in commit order, and
    //! survive a crash at any point of an append. It used to be written after
    //! the database commit and only flushed: a crash could keep a write the
    //! binlog never saw, a partial record at the end of a segment made it
    //! unreadable and reset the LSN counter to 0, and so did two restarts
    //! without a write.
    use super::*;
    use crate::{Db, Validation};

    fn kv(k: &str, v: &str) -> (Vec<u8>, Vec<u8>) {
        (k.as_bytes().to_vec(), v.as_bytes().to_vec())
    }

    fn newest_segment(dir: &Path) -> PathBuf {
        dir.join(segment_name(*list_seqs(dir).unwrap().last().unwrap()))
    }

    fn binlog_lsn(data: &Path) -> Option<u64> {
        let s = crate::Storage::open(data).unwrap();
        s.get(crate::BINLOG_LSN_KEY)
            .unwrap()
            .map(|v| u64::from_le_bytes(v[..8].try_into().unwrap()))
    }

    /// The data file of a database with a binlog is synced only by the
    /// periodic flush. A new database recorded how far it held the binlog only
    /// with its first commit, so when the machine went down before the first
    /// flush the file came back empty and without that record -- and the
    /// commits in the binlog were never replayed.
    #[tokio::test]
    async fn a_new_database_records_its_binlog_position_before_any_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, log) = (tmp.path().join("d.edb"), tmp.path().join("log"));
        let db = Db::open_with_binlog(&data, Some(log.clone())).unwrap();
        let closed = db.close_waiter();
        drop(db);
        assert!(closed.wait(std::time::Duration::from_secs(5)));
        assert_eq!(binlog_lsn(&data), Some(0), "recorded, and durably, at open");
    }

    /// What that loss left behind: an empty data file and a binlog with the
    /// whole history. The commits are replayed.
    #[tokio::test]
    async fn an_empty_database_gets_back_a_complete_binlog() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("log");
        session(
            &tmp.path().join("first.edb"),
            &log,
            &[("data::a", "1"), ("data::b", "2"), ("data::c", "3")],
        )
        .await;
        // The same binlog with a data file that lost every commit.
        let data = tmp.path().join("d.edb");
        let db = Db::open_with_binlog(&data, Some(log.clone())).unwrap();
        for k in ["data::a", "data::b", "data::c"] {
            assert!(
                db.get(k.as_bytes().to_vec()).await.unwrap().is_some(),
                "{k}"
            );
        }
        assert_eq!(db.current_lsn(), 3);
        let closed = db.close_waiter();
        drop(db);
        assert!(closed.wait(std::time::Duration::from_secs(5)));

        // A binlog that no longer starts at LSN 1 cannot rebuild a database:
        // nothing is replayed into an empty one.
        session(&data, &log, &[("data::d", "4")]).await;
        let first = log.join(segment_name(list_seqs(&log).unwrap()[0]));
        std::fs::remove_file(first).unwrap();
        assert_eq!(max_lsn(&log).unwrap(), 4);
        let data = tmp.path().join("e.edb");
        let db = Db::open_with_binlog(&data, Some(log.clone())).unwrap();
        assert!(db.get(b"data::d".to_vec()).await.unwrap().is_none());
        let closed = db.close_waiter();
        drop(db);
        assert!(closed.wait(std::time::Duration::from_secs(5)));
    }

    /// A database from before 1.12.18 that already holds its data: it records
    /// the binlog's end, and nothing is applied twice.
    #[tokio::test]
    async fn a_database_with_data_but_no_position_takes_the_binlogs_end() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, log) = (tmp.path().join("d.edb"), tmp.path().join("log"));
        session(&data, &log, &[("data::a", "1"), ("data::b", "2")]).await;
        {
            let s = crate::Storage::open(&data).unwrap();
            s.apply(
                &[(b"data::a".to_vec(), b"changed".to_vec())],
                &[crate::BINLOG_LSN_KEY.to_vec()],
            )
            .unwrap();
        }
        let db = Db::open_with_binlog(&data, Some(log.clone())).unwrap();
        assert_eq!(
            db.get(b"data::a".to_vec()).await.unwrap(),
            Some(b"changed".to_vec()),
            "the binlog was applied over newer data"
        );
        let closed = db.close_waiter();
        drop(db);
        assert!(closed.wait(std::time::Duration::from_secs(5)));
        assert_eq!(binlog_lsn(&data), Some(2));
    }

    /// Open, write, close: what a server start, some commits and a stop leave.
    async fn session(data: &Path, log: &Path, writes: &[(&str, &str)]) -> u64 {
        let db = Db::open_with_binlog(data, Some(log.to_path_buf())).unwrap();
        for (k, v) in writes {
            db.commit(vec![kv(k, v)], vec![]).await.unwrap();
        }
        let lsn = db.current_lsn();
        let closed = db.close_waiter();
        drop(db);
        assert!(closed.wait(std::time::Duration::from_secs(5)));
        lsn
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_commit_is_logged_in_order_and_the_lsn_survives_restarts() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, log) = (tmp.path().join("d.edb"), tmp.path().join("binlog"));
        assert_eq!(session(&data, &log, &[("a", "1"), ("b", "2")]).await, 2);
        // Two starts without a write leave two empty newest segments.
        assert_eq!(session(&data, &log, &[]).await, 2);
        assert_eq!(session(&data, &log, &[]).await, 2);
        assert_eq!(session(&data, &log, &[("c", "3")]).await, 3);
        let lsns: Vec<u64> = read_since(&log, 0, u64::MAX)
            .unwrap()
            .iter()
            .map(|r| r.lsn)
            .collect();
        assert_eq!(lsns, [1, 2, 3]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_commits_are_all_logged_once() {
        let tmp = tempfile::tempdir().unwrap();
        let db =
            Db::open_with_binlog(tmp.path().join("d.edb"), Some(tmp.path().join("log"))).unwrap();
        let tasks: Vec<_> = (0..8)
            .map(|t| {
                let db = db.clone();
                tokio::spawn(async move {
                    for i in 0..50 {
                        db.commit(vec![kv(&format!("k{t}-{i}"), "v")], vec![])
                            .await
                            .unwrap();
                    }
                })
            })
            .collect();
        for t in tasks {
            t.await.unwrap();
        }
        let recs = read_since(tmp.path().join("log"), 0, u64::MAX).unwrap();
        let lsns: Vec<u64> = recs.iter().map(|r| r.lsn).collect();
        assert_eq!(lsns, (1..=400).collect::<Vec<_>>());
        assert_eq!(db.current_lsn(), 400);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_conflicting_commit_is_not_logged() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("log");
        let db = Db::open_with_binlog(tmp.path().join("d.edb"), Some(log.clone())).unwrap();
        db.commit(vec![kv("a", "1")], vec![]).await.unwrap();
        let stale = Validation {
            keys: vec![(b"a".to_vec(), Some(b"0".to_vec()))],
            ranges: Vec::new(),
        };
        assert!(db
            .commit_validated(stale, vec![kv("a", "2")], vec![])
            .await
            .is_err());
        db.commit(vec![kv("b", "1")], vec![]).await.unwrap();
        let recs = read_since(&log, 0, u64::MAX).unwrap();
        assert_eq!(recs.iter().map(|r| r.lsn).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(recs[1].puts, vec![kv("b", "1")]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_partial_record_left_by_a_crash_is_cut_off() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, log) = (tmp.path().join("d.edb"), tmp.path().join("binlog"));
        session(&data, &log, &[("a", "1"), ("b", "2")]).await;
        // A crash mid-append: a length and checksum, then half a payload.
        let seg = newest_segment(&log);
        let full = std::fs::metadata(&seg).unwrap().len();
        let mut f = File::options().append(true).open(&seg).unwrap();
        f.write_all(&500u32.to_le_bytes()).unwrap();
        f.write_all(&[7u8; 4 + 100]).unwrap();
        drop(f);
        assert_eq!(
            max_lsn(&log).unwrap(),
            2,
            "readers stop at the partial record"
        );
        assert_eq!(session(&data, &log, &[("c", "3")]).await, 3);
        assert_eq!(std::fs::metadata(&seg).unwrap().len(), full);
        assert_eq!(read_since(&log, 0, u64::MAX).unwrap().len(), 3);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_damaged_record_before_the_newest_segment_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, log) = (tmp.path().join("d.edb"), tmp.path().join("binlog"));
        session(&data, &log, &[("a", "1"), ("b", "2")]).await;
        session(&data, &log, &[("c", "3")]).await;
        let first = log.join(segment_name(list_seqs(&log).unwrap()[0]));
        let mut bytes = std::fs::read(&first).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        std::fs::write(&first, bytes).unwrap();
        let Err(err) = read_since(&log, 0, u64::MAX) else {
            panic!("a damaged older segment must not read as fine");
        };
        assert!(err.to_string().contains("damaged"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_write_logged_but_not_committed_is_applied_at_open() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, log) = (tmp.path().join("d.edb"), tmp.path().join("binlog"));
        session(&data, &log, &[("a", "1")]).await;
        // A crash after the binlog fsync, before the database commit.
        let puts = vec![kv("b", "2")];
        BinlogWriter::open(&log, true)
            .unwrap()
            .append_group(&[(2, puts.as_slice(), &[])])
            .unwrap();
        let db = Db::open_with_binlog(&data, Some(log.clone())).unwrap();
        assert_eq!(db.get(b"b".to_vec()).await.unwrap(), Some(b"2".to_vec()));
        assert_eq!(db.current_lsn(), 2);
        db.commit(vec![kv("c", "3")], vec![]).await.unwrap();
        assert_eq!(db.current_lsn(), 3);
        let lsns: Vec<u64> = read_since(&log, 0, u64::MAX)
            .unwrap()
            .iter()
            .map(|r| r.lsn)
            .collect();
        assert_eq!(lsns, [1, 2, 3]);
    }

    #[test]
    fn relaxed_durability_syncs_the_binlog_at_the_flush() {
        // Without a per-group fsync the records still reach the file at once
        // (a process crash keeps them), and the flush's sync point holds the
        // writer off while it syncs.
        let tmp = tempfile::tempdir().unwrap();
        let mut w = BinlogWriter::open(tmp.path(), false).unwrap();
        let puts = vec![kv("a", "1")];
        w.append_group(&[(1, puts.as_slice(), &[])]).unwrap();
        assert_eq!(max_lsn(tmp.path()).unwrap(), 1);
        let sync = w.sync_handle();
        let flushed = sync.durable_then(|| Ok(7)).unwrap();
        assert_eq!(flushed, 7);
    }

    #[test]
    fn a_rotated_segment_keeps_its_records_and_the_sync_point_follows() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = BinlogWriter::open(tmp.path(), false).unwrap();
        w.segment_max = 1; // every group starts a new segment
        let sync = w.sync_handle();
        for lsn in 1..=3 {
            let puts = vec![kv(&format!("k{lsn}"), "v")];
            w.append_group(&[(lsn, puts.as_slice(), &[])]).unwrap();
            sync.durable_then(|| Ok(())).unwrap();
        }
        assert_eq!(list_seqs(tmp.path()).unwrap().len(), 3);
        let lsns: Vec<u64> = read_since(tmp.path(), 0, u64::MAX)
            .unwrap()
            .iter()
            .map(|r| r.lsn)
            .collect();
        assert_eq!(lsns, [1, 2, 3]);
    }

    /// A catch-up reads back from the newest segment only as far as it
    /// needs: a damaged old segment it does not need does not stop it. It used
    /// to read every segment, into memory, to keep the end.
    #[test]
    fn a_catch_up_reads_only_the_segments_it_needs() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = BinlogWriter::open(tmp.path(), false).unwrap();
        w.segment_max = 1; // every group starts a new segment
        for lsn in 1..=5 {
            let puts = vec![kv(&format!("k{lsn}"), "v")];
            w.append_group(&[(lsn, puts.as_slice(), &[])]).unwrap();
        }
        drop(w);
        let first = tmp
            .path()
            .join(segment_name(list_seqs(tmp.path()).unwrap()[0]));
        let mut bytes = std::fs::read(&first).unwrap();
        let at = bytes.len() - 3;
        bytes[at] ^= 0xff;
        std::fs::write(&first, bytes).unwrap();
        let lsns: Vec<u64> = read_since(tmp.path(), 3, u64::MAX)
            .unwrap()
            .iter()
            .map(|r| r.lsn)
            .collect();
        assert_eq!(lsns, [4, 5]);
        // A read that needs the damaged segment still reports it.
        assert!(read_since(tmp.path(), 0, u64::MAX).is_err());
    }

    /// Replay applies records in batches, in order, and stops where told --
    /// in the middle of a batch too.
    #[tokio::test(flavor = "multi_thread")]
    async fn replay_applies_in_order_and_stops_where_told() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("log");
        let data = tmp.path().join("d.edb");
        let db = Db::open_with_binlog(&data, Some(log.clone())).unwrap();
        for i in 0..1200u32 {
            // Each key is written, then the previous one deleted: order matters.
            let mut deletes = vec![];
            if i > 0 {
                deletes.push(format!("data::k{}", i - 1).into_bytes());
            }
            db.commit(vec![kv(&format!("data::k{i}"), "v")], deletes)
                .await
                .unwrap();
        }
        let closed = db.close_waiter();
        drop(db);
        assert!(closed.wait(std::time::Duration::from_secs(5)));

        let restored = Db::open(tmp.path().join("r.edb")).unwrap();
        assert_eq!(
            replay(&log, &restored, Some(1100), None).await.unwrap(),
            1100
        );
        let keys: Vec<Vec<u8>> = restored
            .snapshot()
            .unwrap()
            .scan_range(b"data::", Some(b"data:;"), 10)
            .unwrap()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, [b"data::k1099".to_vec()]);
    }

    #[test]
    fn a_group_whose_commit_failed_is_taken_back_out() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = BinlogWriter::open(tmp.path(), true).unwrap();
        let one = vec![kv("a", "1")];
        let two = vec![kv("b", "2")];
        w.append_group(&[(1, one.as_slice(), &[])]).unwrap();
        let mark = w.append_group(&[(2, two.as_slice(), &[])]).unwrap();
        w.undo(mark).unwrap();
        assert_eq!(max_lsn(tmp.path()).unwrap(), 1);
        let three = vec![kv("c", "3")];
        w.append_group(&[(2, three.as_slice(), &[])]).unwrap();
        let recs = read_since(tmp.path(), 0, u64::MAX).unwrap();
        assert_eq!(recs.iter().map(|r| r.lsn).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(recs[1].puts, three);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_segment_in_the_original_format_is_still_read() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("binlog");
        std::fs::create_dir_all(&log).unwrap();
        let mut old = Vec::new();
        for lsn in 1..=2u64 {
            let rec = BinlogRecord {
                lsn,
                ts_ms: 0,
                puts: vec![kv(&format!("k{lsn}"), "v")],
                deletes: Vec::new(),
            };
            let payload = bincode::serialize(&rec).unwrap();
            old.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            old.extend_from_slice(&payload);
        }
        std::fs::write(log.join(segment_name(1)), old).unwrap();
        assert_eq!(max_lsn(&log).unwrap(), 2);
        let db = Db::open_with_binlog(tmp.path().join("d.edb"), Some(log.clone())).unwrap();
        assert_eq!(db.current_lsn(), 2);
        db.commit(vec![kv("k3", "v")], vec![]).await.unwrap();
        let restored = Db::in_memory().unwrap();
        assert_eq!(replay(&log, &restored, None, None).await.unwrap(), 3);
        assert_eq!(
            restored.get(b"k1".to_vec()).await.unwrap(),
            Some(b"v".to_vec())
        );
        assert_eq!(
            restored.get(b"k3".to_vec()).await.unwrap(),
            Some(b"v".to_vec())
        );
    }

    /// The newest segment is the one being written to: a purge past it used
    /// to delete it, and every later commit went into the deleted file.
    #[test]
    fn a_purge_never_deletes_the_segment_being_written() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = BinlogWriter::open(tmp.path(), true).unwrap();
        w.segment_max = 1; // every group starts a new segment
        for lsn in 1..=3 {
            let puts = vec![kv(&format!("k{lsn}"), "v")];
            w.append_group(&[(lsn, puts.as_slice(), &[])]).unwrap();
        }
        assert_eq!(purge(tmp.path(), "binlog.999999").unwrap(), 2);
        let puts = vec![kv("k4", "v")];
        w.append_group(&[(4, puts.as_slice(), &[])]).unwrap();
        let lsns: Vec<u64> = read_since(tmp.path(), 0, u64::MAX)
            .unwrap()
            .iter()
            .map(|r| r.lsn)
            .collect();
        assert_eq!(lsns, [3, 4]);
    }

    fn counter(v: u64) -> (Vec<u8>, Vec<u8>) {
        (b"meta::wcount::t".to_vec(), v.to_le_bytes().to_vec())
    }

    /// Commit `writes` to `db`, each with the table's write counter.
    async fn write(db: &Db, writes: &[(&str, &str)]) {
        for (k, v) in writes {
            db.commit(vec![kv(k, v), counter(0)], vec![]).await.unwrap();
        }
    }

    async fn close(db: Db) {
        let closed = db.close_waiter();
        drop(db);
        assert!(closed.wait(std::time::Duration::from_secs(5)));
    }

    /// Point-in-time recovery: a backup rolled forward to just before a bad
    /// write. Replay applied every record from the first one, rolling the
    /// backup over its own history again (moving its write counters on once
    /// more each), and recorded nothing, so a server started on the result
    /// with the binlog applied the rest of it -- the bad write included.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_recovery_to_a_point_stays_at_that_point() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, log) = (tmp.path().join("d.edb"), tmp.path().join("log"));
        let backup = tmp.path().join("backup.edb");
        let db = Db::open_with_binlog(&data, Some(log.clone())).unwrap();
        write(&db, &[("data::a", "1"), ("data::b", "2")]).await;
        db.backup_to(backup.clone()).await.unwrap();
        write(&db, &[("data::c", "3"), ("data::d", "4")]).await;
        let wanted = db.get(b"meta::wcount::t".to_vec()).await.unwrap();
        // The bad write, at LSN 5.
        db.commit(vec![], vec![b"data::c".to_vec()]).await.unwrap();
        close(db).await;

        let restored = Db::open(&backup).unwrap();
        assert_eq!(replay(&log, &restored, Some(4), None).await.unwrap(), 2);
        assert_eq!(
            restored.get(b"meta::wcount::t".to_vec()).await.unwrap(),
            wanted,
            "the backup's own records were applied again"
        );
        assert!(restored.get(b"data::c".to_vec()).await.unwrap().is_some());
        // Past where it is: refused, not a silent no-op.
        assert!(replay(&log, &restored, Some(3), None).await.is_err());
        close(restored).await;
        assert_eq!(binlog_lsn(&backup), Some(4));

        // On the binlog it was recovered from: refused, not rolled on.
        let Err(err) = Db::open_with_binlog(&backup, Some(log.clone())) else {
            panic!("the server applied what the recovery left out");
        };
        assert!(err.to_string().contains("recovered"), "{err}");

        // On a new binlog: as recovered, logging from there.
        let fresh = tmp.path().join("fresh");
        let db = Db::open_with_binlog(&backup, Some(fresh.clone())).unwrap();
        assert!(db.get(b"data::c".to_vec()).await.unwrap().is_some());
        assert_eq!(db.current_lsn(), 4);
        db.commit(vec![kv("data::e", "5")], vec![]).await.unwrap();
        close(db).await;
        assert_eq!(read_since(&fresh, 0, u64::MAX).unwrap()[0].lsn, 5);
        // And after a crash between a binlog write and its commit, recovery
        // applies the binlog again: the recovery's mark is gone.
        let puts = vec![kv("data::f", "6")];
        BinlogWriter::open(&fresh, true)
            .unwrap()
            .append_group(&[(6, puts.as_slice(), &[])])
            .unwrap();
        let db = Db::open_with_binlog(&backup, Some(fresh)).unwrap();
        assert!(db.get(b"data::f".to_vec()).await.unwrap().is_some());
        close(db).await;

        // Replayed to the binlog's end, the database is the binlog's again.
        let whole = tmp.path().join("whole.edb");
        let db = Db::open(&whole).unwrap();
        assert_eq!(replay(&log, &db, None, None).await.unwrap(), 5);
        close(db).await;
        let db = Db::open_with_binlog(&whole, Some(log)).unwrap();
        assert!(db.get(b"data::c".to_vec()).await.unwrap().is_none());
        assert_eq!(db.current_lsn(), 5);
        close(db).await;
    }

    /// A binlog that no longer holds the records right after the database's
    /// -- purged past an older backup -- had its later records applied over
    /// the gap, at open and by replay. Both refuse now.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_binlog_with_a_gap_after_the_database_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, log) = (tmp.path().join("d.edb"), tmp.path().join("log"));
        let backup = tmp.path().join("backup.edb");
        let db = Db::open_with_binlog(&data, Some(log.clone())).unwrap();
        write(&db, &[("data::a", "1")]).await;
        db.backup_to(backup.clone()).await.unwrap();
        close(db).await;
        session(&data, &log, &[("data::b", "2")]).await;
        session(&data, &log, &[("data::c", "3")]).await;
        // The segment with LSN 2.
        let seqs = list_seqs(&log).unwrap();
        let with_2 = seqs
            .iter()
            .find(|&&seq| {
                read_segment(&log.join(segment_name(seq)))
                    .unwrap()
                    .records
                    .iter()
                    .any(|r| r.lsn == 2)
            })
            .unwrap();
        std::fs::remove_file(log.join(segment_name(*with_2))).unwrap();

        let copy = tmp.path().join("copy.edb");
        std::fs::copy(&backup, &copy).unwrap();
        let restored = Db::open(&copy).unwrap();
        let err = replay(&log, &restored, None, None).await.unwrap_err();
        assert!(err.to_string().contains("no records 2..2"), "{err}");
        assert!(restored.get(b"data::c".to_vec()).await.unwrap().is_none());
        close(restored).await;

        let Err(err) = Db::open_with_binlog(&backup, Some(log)) else {
            panic!("records were applied over a gap");
        };
        assert!(err.to_string().contains("no record at LSN 2"), "{err}");
    }
}

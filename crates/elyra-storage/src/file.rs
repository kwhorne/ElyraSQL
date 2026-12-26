//! Opening the database file: converting one that an older version wrote, and
//! keeping older versions out of it while it is open.

use std::path::Path;

use elyra_core::{Error, Result};
use redb::{Database, DatabaseError};

/// An open database file. The fields are dropped in order: the older versions'
/// lock is let go once the database is closed.
pub(crate) struct OpenFile {
    pub(crate) db: Database,
    pub(crate) lock: OldLock,
}

/// Open (or create) the database file at `path` with `cache` bytes of page
/// cache, converting it first if ElyraSQL 1.13.49 or older wrote it.
pub(crate) fn open(path: &Path, cache: usize) -> Result<OpenFile> {
    let create = || redb::Builder::new().set_cache_size(cache).create(path);
    let db = match create() {
        Err(DatabaseError::UpgradeRequired(_)) => {
            convert(path, cache)?;
            create()
        }
        other => other,
    }
    .map_err(|e| match e {
        // redb reports this as its own variant, so the distinction survives
        // without anyone matching on the message text.
        DatabaseError::DatabaseAlreadyOpen => locked(path),
        other => Error::Storage(other.to_string()),
    })?;
    let lock = OldLock::take(path);
    Ok(OpenFile { db, lock })
}

fn locked(path: &Path) -> Error {
    Error::StorageLocked(path.display().to_string())
}

/// Convert the file at `path`, in place, from the format redb 2 wrote to the
/// one later versions read. The rows stay where they are: only the free-space
/// bookkeeping is written anew, so this takes about as long for a large file as
/// for a small one. (A file that was not closed is first recovered, as at any
/// open.)
///
/// The new format is put in place by a commit. Interrupted before it, the file
/// is still one that older versions open, and the next open converts it.
fn convert(path: &Path, cache: usize) -> Result<()> {
    tracing::info!(
        path = %path.display(),
        "converting the database file to the format of this version; \
         ElyraSQL 1.13.49 and older cannot be relied on to open it afterwards"
    );
    let started = std::time::Instant::now();
    let failed = |e: String| {
        Error::Storage(format!(
            "cannot convert the database file {} to the format of this version: {e}",
            path.display()
        ))
    };
    let mut db = redb2::Builder::new()
        .set_cache_size(cache)
        .open(path)
        .map_err(|e| match e {
            redb2::DatabaseError::DatabaseAlreadyOpen => locked(path),
            other => failed(other.to_string()),
        })?;
    db.upgrade().map_err(|e| failed(e.to_string()))?;
    drop(db);
    tracing::info!(elapsed = ?started.elapsed(), "database file converted");
    Ok(())
}

/// The whole-file lock that ElyraSQL 1.13.49 and older look for.
///
/// redb 5 locks ranges of bytes. On Linux those are another kind of lock, which
/// the older versions do not see: an old `elyrasql backup` run beside a new
/// server would open the file, and recover it as if after a crash while the
/// server was writing to it. Elsewhere the two kinds exclude each other.
///
/// Taken after redb has opened the file, as redb checks for this lock to find
/// an older version that has the file open. Not getting it is no error, then:
/// on NFS, where the two kinds do exclude each other, redb's own is in the way.
#[derive(Default)]
pub(crate) struct OldLock(#[allow(dead_code)] Option<std::fs::File>);

impl OldLock {
    #[cfg(target_os = "linux")]
    fn take(path: &Path) -> Self {
        use std::os::fd::AsRawFd;
        let taken = std::fs::File::open(path).ok().filter(|file| {
            // SAFETY: the descriptor is open for as long as `file` lives.
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
        });
        if taken.is_none() {
            tracing::debug!("the lock that older versions look for was not taken");
        }
        Self(taken)
    }

    #[cfg(not(target_os = "linux"))]
    fn take(_: &Path) -> Self {
        Self(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Storage;

    const OLD_KV: redb2::TableDefinition<&[u8], &[u8]> = redb2::TableDefinition::new("elyra_kv");

    fn key(i: u32) -> Vec<u8> {
        format!("data::t::{:08x}", i.wrapping_mul(0x9E37_79B1)).into_bytes()
    }

    /// Values of all sizes, some longer than a page.
    fn value(i: u32) -> Vec<u8> {
        i.to_le_bytes()
            .repeat(1 + (i as usize % 50) * if i.is_multiple_of(97) { 40 } else { 1 })
    }

    /// A database as ElyraSQL 1.13.49 leaves it, still open: rows written over
    /// several commits, one of them not synced itself, and every third deleted.
    fn old_database(path: &Path) -> redb2::Database {
        let db = redb2::Database::create(path).unwrap();
        for part in 0..4u32 {
            let mut wtx = db.begin_write().unwrap();
            if part == 2 {
                wtx.set_durability(redb2::Durability::None);
            }
            {
                let mut t = wtx.open_table(OLD_KV).unwrap();
                for i in part * 1000..(part + 1) * 1000 {
                    t.insert(key(i).as_slice(), value(i).as_slice()).unwrap();
                }
                for i in (part * 1000..(part + 1) * 1000).filter(|i| i % 3 == 0) {
                    t.remove(key(i).as_slice()).unwrap();
                }
            }
            wtx.commit().unwrap();
        }
        db
    }

    fn assert_holds_the_rows(s: &Storage) {
        let mut expected: Vec<_> = (0..4000u32)
            .filter(|i| i % 3 != 0)
            .map(|i| (key(i), value(i)))
            .collect();
        expected.sort();
        assert!(s.scan_prefix(b"data::t::").unwrap() == expected);
        for i in 0..4000 {
            assert_eq!(s.get(&key(i)).unwrap(), (i % 3 != 0).then(|| value(i)));
        }
    }

    #[test]
    fn a_file_of_an_older_version_is_converted_when_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.edb");
        drop(old_database(&path));
        // What this is about: redb itself refuses the file.
        assert!(matches!(
            Database::create(&path),
            Err(DatabaseError::UpgradeRequired(2))
        ));

        let s = Storage::open(&path).unwrap();
        assert_holds_the_rows(&s);
        s.put(b"data::u::1", b"new").unwrap();
        drop(s);

        // Converted for good, not at every open.
        drop(Database::create(&path).unwrap());
        let s = Storage::open(&path).unwrap();
        assert_holds_the_rows(&s);
        assert_eq!(s.get(b"data::u::1").unwrap().as_deref(), Some(&b"new"[..]));
    }

    #[test]
    fn a_file_an_older_version_did_not_close_is_converted_too() {
        let dir = tempfile::tempdir().unwrap();
        let (running, crashed) = (dir.path().join("a.edb"), dir.path().join("b.edb"));
        let db = old_database(&running);
        // The file as a crash leaves it.
        std::fs::copy(&running, &crashed).unwrap();
        drop(db);
        assert_holds_the_rows(&Storage::open(&crashed).unwrap());
    }

    #[test]
    fn a_file_an_older_version_has_open_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.edb");
        let db = old_database(&path);
        assert!(matches!(Storage::open(&path), Err(Error::StorageLocked(_))));
        drop(db);
        // Not converted meanwhile.
        drop(redb2::Database::open(&path).unwrap());
        assert_holds_the_rows(&Storage::open(&path).unwrap());
    }

    /// On Linux this is what [`OldLock`] is for.
    #[test]
    fn an_older_version_cannot_open_a_file_that_is_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.edb");
        let s = Storage::open(&path).unwrap();
        s.put(b"data::t::1", b"x").unwrap();
        assert!(matches!(
            redb2::Database::open(&path),
            Err(redb2::DatabaseError::DatabaseAlreadyOpen)
        ));
        assert!(matches!(Storage::open(&path), Err(Error::StorageLocked(_))));
        // And it is free again once closed.
        drop(s);
        let s = Storage::open(&path).unwrap();
        assert_eq!(s.get(b"data::t::1").unwrap().as_deref(), Some(&b"x"[..]));
    }

    #[test]
    fn a_file_that_cannot_be_converted_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.edb");
        drop(old_database(&path));
        // ElyraSQL makes no such savepoint; it is what redb refuses to convert.
        let db = redb2::Database::open(&path).unwrap();
        let wtx = db.begin_write().unwrap();
        wtx.persistent_savepoint().unwrap();
        wtx.commit().unwrap();
        drop(db);
        let Err(Error::Storage(message)) = Storage::open(&path) else {
            panic!("opened");
        };
        assert!(
            message.contains("cannot convert the database file"),
            "{message}"
        );
        assert!(message.contains("old.edb"), "{message}");
        // Still what it was.
        drop(redb2::Database::open(&path).unwrap());
    }
}

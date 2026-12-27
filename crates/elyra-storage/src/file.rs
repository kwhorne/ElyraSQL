//! Opening the database file: converting one that an older version wrote, and
//! keeping older versions out of it while it is open.

use std::io;
use std::path::Path;
use std::sync::Mutex;

use elyra_core::{Error, Result};
use redb::{Database, DatabaseError};

/// An open database file. The fields are dropped in order: the older versions'
/// lock is let go once the database is closed.
pub(crate) struct OpenFile {
    pub(crate) db: Database,
    pub(crate) lock: OldLock,
}

/// Open (or create) the database file at `path` with `cache` bytes of page
/// cache, converting it first if ElyraSQL 1.13.50 or older wrote it.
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
/// The new format is put in place by a commit. Interrupted before it, also by a
/// power cut (see [`HeaderLast`]), the file is still one that older versions
/// open, and the next open converts it.
fn convert(path: &Path, cache: usize) -> Result<()> {
    tracing::info!(
        path = %path.display(),
        "converting the database file to the format of this version; \
         ElyraSQL 1.13.50 and older cannot be relied on to open it afterwards"
    );
    let started = std::time::Instant::now();
    let failed = |e: String| {
        Error::Storage(format!(
            "cannot convert the database file {} to the format of this version: {e}",
            path.display()
        ))
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| failed(e.to_string()))?;
    let file = redb2::backends::FileBackend::new(file).map_err(|e| match e {
        redb2::DatabaseError::DatabaseAlreadyOpen => locked(path),
        other => failed(other.to_string()),
    })?;
    upgrade(HeaderLast::new(file), cache).map_err(failed)?;
    tracing::info!(elapsed = ?started.elapsed(), "database file converted");
    Ok(())
}

fn upgrade(file: impl redb2::StorageBackend, cache: usize) -> std::result::Result<(), String> {
    let mut db = redb2::Builder::new()
        .set_cache_size(cache)
        .create_with_backend(file)
        .map_err(|e| e.to_string())?;
    db.upgrade().map_err(|e| e.to_string())?;
    Ok(())
}

/// The file as redb 2 sees it while it is converted, with its header written
/// only once everything written before it is on the disk.
///
/// Having recovered a file that was not closed, redb 2 writes which pages are in
/// use, and a header that says this can be relied on, and then syncs once. The
/// two may reach the disk in either order. After a power cut that left only the
/// header there, the next open believed an old list of pages, wrote over some
/// that were in use, and destroyed the database.
#[derive(Debug)]
struct HeaderLast<B> {
    file: B,
    /// The header, at offset 0, from when it is written until the next sync.
    header: Mutex<Option<Vec<u8>>>,
}

impl<B> HeaderLast<B> {
    fn new(file: B) -> Self {
        Self {
            file,
            header: Mutex::new(None),
        }
    }

    fn header(&self) -> std::sync::MutexGuard<'_, Option<Vec<u8>>> {
        self.header.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<B: redb2::StorageBackend> redb2::StorageBackend for HeaderLast<B> {
    fn len(&self) -> io::Result<u64> {
        self.file.len()
    }

    fn read(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let header = self.header();
        let mut data = self.file.read(offset, len)?;
        if let Some(header) = header.as_ref().filter(|h| offset < h.len() as u64) {
            let header = &header[offset as usize..];
            let n = header.len().min(len);
            data[..n].copy_from_slice(&header[..n]);
        }
        Ok(data)
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.file.set_len(len)
    }

    fn sync_data(&self, _eventual: bool) -> io::Result<()> {
        let mut header = self.header();
        self.file.sync_data(false)?;
        if let Some(data) = header.as_ref() {
            self.file.write(0, data)?;
            self.file.sync_data(false)?;
            *header = None;
        }
        Ok(())
    }

    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        // The header is all that redb writes to the first page, and in one piece.
        if offset == 0 {
            *self.header() = Some(data.to_vec());
            return Ok(());
        }
        self.file.write(offset, data)
    }
}

/// The whole-file lock that ElyraSQL 1.13.50 and older look for.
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

    /// A database as ElyraSQL 1.13.50 leaves it, still open: rows written over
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

    /// A disk whose power can go: what is synced, what was written since, and
    /// what could be on it if the power went before each sync.
    #[derive(Debug, Default)]
    struct Disk {
        synced: Vec<u8>,
        written: Vec<u8>,
        since: Vec<(u64, Vec<u8>)>,
        after_power_cuts: Vec<Vec<u8>>,
    }

    fn put(image: &mut Vec<u8>, offset: u64, data: &[u8]) {
        let end = offset as usize + data.len();
        image.resize(image.len().max(end), 0);
        image[offset as usize..end].copy_from_slice(data);
    }

    #[derive(Debug, Clone, Default)]
    struct PowerCuts(std::sync::Arc<Mutex<Disk>>);

    impl redb2::StorageBackend for PowerCuts {
        fn len(&self) -> io::Result<u64> {
            Ok(self.0.lock().unwrap().written.len() as u64)
        }
        fn read(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let at = offset as usize;
            Ok(self.0.lock().unwrap().written[at..at + len].to_vec())
        }
        fn set_len(&self, len: u64) -> io::Result<()> {
            let disk = &mut *self.0.lock().unwrap();
            disk.written.resize(len as usize, 0);
            disk.synced.resize(len as usize, 0);
            Ok(())
        }
        fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
            let disk = &mut *self.0.lock().unwrap();
            put(&mut disk.written, offset, data);
            disk.since.push((offset, data.to_vec()));
            Ok(())
        }
        fn sync_data(&self, _: bool) -> io::Result<()> {
            let disk = &mut *self.0.lock().unwrap();
            let since = std::mem::take(&mut disk.since);
            // Nothing written since, only the header, all but it, every other.
            type Kept = fn(usize, u64) -> bool;
            let kept: [Kept; 4] = [
                |_, _| false,
                |_, at| at == 0,
                |_, at| at != 0,
                |i, _| i % 2 == 0,
            ];
            for kept in kept {
                let mut image = disk.synced.clone();
                for (i, (at, data)) in since.iter().enumerate() {
                    if kept(i, *at) {
                        put(&mut image, *at, data);
                    }
                }
                if !disk.after_power_cuts.contains(&image) {
                    disk.after_power_cuts.push(image);
                }
            }
            disk.synced = disk.written.clone();
            Ok(())
        }
    }

    #[test]
    fn a_power_cut_while_a_file_is_converted_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (running, path) = (dir.path().join("a.edb"), dir.path().join("b.edb"));
        let db = old_database(&running);
        let old = std::fs::read(&running).unwrap();
        drop(db);

        let disk = PowerCuts::default();
        *disk.0.lock().unwrap() = Disk {
            synced: old.clone(),
            written: old,
            ..Disk::default()
        };
        upgrade(HeaderLast::new(disk.clone()), 1 << 20).unwrap();

        let disk = disk.0.lock().unwrap();
        assert!(disk.since.is_empty(), "all is synced in the end");
        assert!(disk.after_power_cuts.len() > 10);
        for image in disk.after_power_cuts.iter().chain([&disk.written]) {
            std::fs::write(&path, image).unwrap();
            let s = Storage::open(&path).unwrap();
            assert_holds_the_rows(&s);
            s.put(b"data::u::1", b"new").unwrap();
            assert_holds_the_rows(&s);
        }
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

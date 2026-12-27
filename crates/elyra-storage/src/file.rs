//! The database file as redb 2 sees it, so that a power cut while the file is
//! recovered does not destroy it.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use redb::backends::FileBackend;
use redb::{Database, DatabaseError, StorageBackend};

/// Where the flags stand in redb's header, after the magic number, and the one
/// that says that the file has to be recovered before it is used.
const FLAGS: usize = 9;
const RECOVERY_REQUIRED: u8 = 2;

/// Open (or create) the database at `path` with `cache` bytes of page cache.
pub(crate) fn open(path: &Path, cache: usize) -> Result<Database, DatabaseError> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    open_on(FileBackend::new(file)?, cache)
}

fn open_on(file: impl StorageBackend, cache: usize) -> Result<Database, DatabaseError> {
    let opened = Arc::new(AtomicBool::new(false));
    let file = OrderedFile {
        file,
        opened: opened.clone(),
        header: Mutex::new(None),
    };
    let db = redb::Builder::new()
        .set_cache_size(cache)
        .create_with_backend(file)?;
    opened.store(true, Ordering::Release);
    Ok(db)
}

/// A file whose header says that no recovery is needed only when that is so,
/// whatever of the last writes a power cut leaves.
///
/// Having recovered a file that was not closed, which one of a stopped server
/// is not, redb 2 writes which pages are in use, and a header that says this can
/// be relied on, and then syncs once. The two may reach the disk in either
/// order. After a power cut that left only the header there, the next start
/// believed an old list of pages, wrote over some that were in use, and
/// destroyed the database. It then also cuts the file to its size under such a
/// header, and a start that found the one without the other stopped.
///
/// So while the file is opened, its header keeps saying that it has to be
/// recovered; redb says so itself from then on, until it closes the file. And
/// when it does, the header is written once all else is on the disk.
///
/// The headers that commits write are left as they are: redb finds out by their
/// checksums what such a commit left behind, and syncs once for each.
#[derive(Debug)]
struct OrderedFile<B> {
    file: B,
    /// Set once redb has opened the file.
    opened: Arc<AtomicBool>,
    /// The header that closes the file, from when it is written until the next
    /// sync.
    header: Mutex<Option<Vec<u8>>>,
}

impl<B> OrderedFile<B> {
    fn header(&self) -> MutexGuard<'_, Option<Vec<u8>>> {
        self.header.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<B: StorageBackend> StorageBackend for OrderedFile<B> {
    fn len(&self) -> io::Result<u64> {
        self.file.len()
    }

    fn read(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        // The header is all there is in the first page, and read from its start.
        if offset != 0 {
            return self.file.read(offset, len);
        }
        let header = self.header();
        let mut data = self.file.read(0, len)?;
        if let Some(header) = header.as_ref() {
            let n = header.len().min(len);
            data[..n].copy_from_slice(&header[..n]);
        }
        Ok(data)
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.file.set_len(len)
    }

    fn sync_data(&self, eventual: bool) -> io::Result<()> {
        let mut header = self.header();
        let Some(data) = header.as_ref() else {
            drop(header);
            return self.file.sync_data(eventual);
        };
        self.file.sync_data(false)?;
        self.file.write(0, data)?;
        self.file.sync_data(false)?;
        *header = None;
        Ok(())
    }

    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        if offset != 0 {
            return self.file.write(offset, data);
        }
        let mut header = self.header();
        *header = None;
        if data.get(FLAGS).is_none_or(|f| f & RECOVERY_REQUIRED != 0) {
            return self.file.write(0, data);
        }
        let mut data = data.to_vec();
        if self.opened.load(Ordering::Acquire) {
            *header = Some(data);
            return Ok(());
        }
        data[FLAGS] |= RECOVERY_REQUIRED;
        self.file.write(0, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Storage;
    use redb::TableDefinition;

    const KV: TableDefinition<&[u8], &[u8]> = TableDefinition::new("elyra_kv");

    fn key(i: u32) -> Vec<u8> {
        format!("data::t::{:08x}", i.wrapping_mul(0x9E37_79B1)).into_bytes()
    }

    /// Values of all sizes, some longer than a page.
    fn value(i: u32) -> Vec<u8> {
        i.to_le_bytes()
            .repeat(1 + (i as usize % 50) * if i.is_multiple_of(97) { 40 } else { 1 })
    }

    /// Four commits, with every third row deleted.
    fn fill(db: &Database) {
        for part in 0..4u32 {
            let wtx = db.begin_write().unwrap();
            {
                let mut t = wtx.open_table(KV).unwrap();
                for i in part * 1000..(part + 1) * 1000 {
                    t.insert(key(i).as_slice(), value(i).as_slice()).unwrap();
                }
                for i in (part * 1000..(part + 1) * 1000).filter(|i| i % 3 == 0) {
                    t.remove(key(i).as_slice()).unwrap();
                }
            }
            wtx.commit().unwrap();
        }
    }

    fn assert_holds_the_rows(s: &Storage) {
        let mut expected: Vec<_> = (0..4000u32)
            .filter(|i| i % 3 != 0)
            .map(|i| (key(i), value(i)))
            .collect();
        expected.sort();
        assert!(s.scan_prefix(b"data::t::").unwrap() == expected);
    }

    /// A disk whose power can go: what is synced, what was written since, and
    /// what could be on it if the power went before each sync.
    #[derive(Debug, Default)]
    struct Disk {
        synced: Vec<u8>,
        written: Vec<u8>,
        since: Vec<(u64, Vec<u8>)>,
        after_power_cuts: Vec<Vec<u8>>,
        syncs: usize,
    }

    fn put(image: &mut Vec<u8>, offset: u64, data: &[u8]) {
        let end = offset as usize + data.len();
        image.resize(image.len().max(end), 0);
        image[offset as usize..end].copy_from_slice(data);
    }

    #[derive(Debug, Clone, Default)]
    struct PowerCuts(Arc<Mutex<Disk>>);

    impl StorageBackend for PowerCuts {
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
            disk.syncs += 1;
            Ok(())
        }
    }

    #[test]
    fn a_power_cut_while_a_file_is_recovered_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (running, path) = (dir.path().join("a.edb"), dir.path().join("b.edb"));
        let db = Database::create(&running).unwrap();
        fill(&db);
        // The file as a server that is stopped leaves it.
        let stopped = std::fs::read(&running).unwrap();
        drop(db);
        assert_ne!(stopped[FLAGS] & RECOVERY_REQUIRED, 0);

        let disk = PowerCuts::default();
        *disk.0.lock().unwrap() = Disk {
            synced: stopped.clone(),
            written: stopped,
            ..Disk::default()
        };
        let db = open_on(disk.clone(), 1 << 20).unwrap();
        // Until it is closed, every start recovers it.
        for image in &disk.0.lock().unwrap().after_power_cuts {
            assert_ne!(image[FLAGS] & RECOVERY_REQUIRED, 0);
        }
        drop(db);

        let disk = disk.0.lock().unwrap();
        assert!(disk.since.is_empty(), "all is synced in the end");
        assert_eq!(disk.written[FLAGS] & RECOVERY_REQUIRED, 0);
        assert!(disk.after_power_cuts.len() > 4);
        for image in disk.after_power_cuts.iter().chain([&disk.written]) {
            std::fs::write(&path, image).unwrap();
            let s = Storage::open(&path).unwrap();
            assert_holds_the_rows(&s);
            // The damage showed in what was written after.
            for i in 90..100u32 {
                s.put(format!("data::u::{i}").as_bytes(), &value(i))
                    .unwrap();
            }
            assert_holds_the_rows(&s);
            drop(s);
            assert_holds_the_rows(&Storage::open(&path).unwrap());
        }
    }

    #[test]
    fn a_commit_costs_no_more_syncs() {
        let syncs = |disk: &PowerCuts| disk.0.lock().unwrap().syncs;
        let commits = |db: Database, disk: &PowerCuts| {
            let before = syncs(disk);
            fill(&db);
            syncs(disk) - before
        };
        let (plain, ordered) = (PowerCuts::default(), PowerCuts::default());
        let a = redb::Builder::new()
            .create_with_backend(plain.clone())
            .unwrap();
        let b = open_on(ordered.clone(), 1 << 20).unwrap();
        assert_eq!(commits(a, &plain), commits(b, &ordered));
    }
}

//! A disposable, path-free cache. Only a verified file version may be a key.
use rusqlite::{Connection, OpenFlags, params};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::{Duration, Instant},
};

pub type Digest = [u8; 32];

#[derive(Default)]
pub struct Cache {
    store: Option<Mutex<Store>>,
    pub stats: Arc<Stats>,
}

#[derive(Default)]
pub struct Stats {
    pub reused: AtomicU64,
    pub bytes_read: AtomicU64,
}

struct Store {
    db: Connection,
    last_flush: Instant,
    pending: HashMap<Digest, (Digest, Option<Digest>)>,
}

impl Cache {
    pub fn open(stats: Arc<Stats>) -> Self {
        let path = std::env::home_dir().map(|home| home.join("Library/Caches/dev.izadoes.strata"));
        Self::at(path.as_deref(), stats)
    }

    pub fn at(dir: Option<&Path>, stats: Arc<Stats>) -> Self {
        let store = dir.and_then(Store::open).map(Mutex::new);
        Self { store, stats }
    }

    pub fn enabled(&self) -> bool {
        self.store.is_some()
    }

    pub fn get(&self, key: &Digest) -> Option<(Digest, Option<Digest>)> {
        let store = self.store.as_ref()?.lock().unwrap();
        if let Some(value) = store.pending.get(key) {
            return Some(*value);
        }
        store
            .db
            .prepare_cached("SELECT sample, full_hash FROM hashes WHERE version = ?")
            .ok()?
            .query_row([key], |row| Ok((row.get(0)?, row.get(1)?)))
            .ok()
    }

    pub fn put(&self, key: Digest, sample: Digest, full: Option<Digest>) {
        let Some(store) = &self.store else { return };
        let mut store = store.lock().unwrap();
        store.pending.insert(key, (sample, full));
        if store.pending.len() >= 256 || store.last_flush.elapsed() >= Duration::from_secs(1) {
            store.flush();
        }
    }
}

impl Store {
    fn open(dir: &Path) -> Option<Self> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .ok()?;
        let info = dir.symlink_metadata().ok()?;
        if !info.is_dir() || info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
            return None;
        }
        let db = Connection::open_with_flags(
            dir.join("hashes.sqlite3"),
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .ok()?;
        db.busy_timeout(Duration::from_millis(25)).ok()?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;
            PRAGMA journal_mode=WAL;
            PRAGMA synchronous=NORMAL;
            CREATE TABLE IF NOT EXISTS hashes (
                version BLOB PRIMARY KEY, sample BLOB NOT NULL, full_hash BLOB
            );",
        )
        .ok()?;
        Some(Self {
            db,
            last_flush: Instant::now(),
            pending: HashMap::new(),
        })
    }

    // Short transactions let the CLI and window share results even during long checks.
    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        self.last_flush = Instant::now();
        let pending = self.pending.drain();
        let Ok(tx) = self.db.transaction() else {
            return;
        };
        {
            let Ok(mut insert) = tx.prepare_cached(
                "INSERT OR REPLACE INTO hashes(version, sample, full_hash) VALUES (?, ?, ?)",
            ) else {
                return;
            };
            for (key, (sample, full)) in pending {
                if insert.execute(params![key, sample, full]).is_err() {
                    return;
                }
            }
        }
        // Bound the cache by insertion order, including obsolete versions of edited files.
        if tx
            .execute(
                "DELETE FROM hashes WHERE rowid <= (SELECT max(rowid) FROM hashes) - 200000",
                [],
            )
            .is_ok()
        {
            let _ = tx.commit();
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_or_redirected_cache_is_optional() {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("strata-cache-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("hashes.sqlite3");
        fs::write(&path, b"not a database").unwrap();
        assert!(Store::open(&dir).is_none());
        assert_eq!(fs::read(&path).unwrap(), b"not a database");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(dir.join("other"), &path).unwrap();
        assert!(Store::open(&dir).is_none());
        assert!(!dir.join("other").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}

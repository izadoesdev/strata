//! Remembers hashes, so a large file is only read again after it changes.
use crate::saved;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

/// SHA-256 of a file.
pub type Hash = [u8; 32];
/// The start of a SHA-256: of the version of a file, or of a few samples of it.
pub type Short = [u8; 16];

/// A version, the samples, the whole file, which is all zeros until it was needed, and the start
/// of a SHA-256 of all that.
const RECORD: usize = 72;
const MOST: usize = 200_000;

#[derive(Default)]
pub struct Hashes {
    store: Option<Mutex<Store>>,
    /// Files that didn't have to be read.
    pub reused: AtomicU64,
    /// Bytes that did.
    pub read: AtomicU64,
}

struct Store {
    file: File,
    known: HashMap<Short, (Short, Option<Hash>)>,
}

impl Hashes {
    pub fn open() -> Self {
        saved::folder().map_or_else(Self::default, |folder| Self::at(&folder))
    }

    pub fn at(folder: &Path) -> Self {
        Self {
            store: Store::open(&folder.join("hashes")).map(Mutex::new),
            ..Default::default()
        }
    }

    pub fn enabled(&self) -> bool {
        self.store.is_some()
    }

    pub fn get(&self, version: &Short) -> Option<(Short, Option<Hash>)> {
        let known = *self.store.as_ref()?.lock().unwrap().known.get(version)?;
        self.reused.fetch_add(1, Relaxed);
        Some(known)
    }

    pub fn put(&self, version: Short, sample: Short, whole: Option<Hash>) {
        let Some(store) = &self.store else { return };
        let mut store = store.lock().unwrap();
        store.known.insert(version, (sample, whole));
        // One small append at a time lets the window and the command line share the file.
        store.file.write_all(&record(version, sample, whole)).ok();
    }
}

fn record(version: Short, sample: Short, whole: Option<Hash>) -> [u8; RECORD] {
    let mut record = [0; RECORD];
    record[..16].copy_from_slice(&version);
    record[16..32].copy_from_slice(&sample);
    record[32..64].copy_from_slice(&whole.unwrap_or_default());
    let check = check(&record[..64]);
    record[64..].copy_from_slice(&check);
    record
}

fn check(record: &[u8]) -> [u8; 8] {
    *Sha256::digest(record).first_chunk().unwrap()
}

impl Store {
    fn open(path: &Path) -> Option<Self> {
        let open = || {
            File::options()
                .read(true)
                .append(true)
                .create(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)
        };
        let mut file = open().ok()?;
        let mut data = vec![];
        std::io::Read::read_to_end(&mut file, &mut data).ok()?;
        let (records, rest) = data.as_chunks::<RECORD>();
        let count = records.len();
        let mut records = records.to_vec();
        records.retain(|record| check(&record[..64]) == record[64..]);
        if records.len() > MOST {
            records.drain(..records.len() - MOST / 2);
        }
        // Write what is left again when some of it was too old, damaged or cut short.
        if records.len() < count || !rest.is_empty() {
            saved::replace(path, records.as_flattened()).ok()?;
            file = open().ok()?;
        }
        let known = records.iter().map(|record| {
            let (version, rest) = record.split_first_chunk().unwrap();
            let (sample, rest) = rest.split_first_chunk().unwrap();
            let whole: Hash = *rest.first_chunk().unwrap();
            (
                *version,
                (*sample, Some(whole).filter(|h| *h != Hash::default())),
            )
        });
        Some(Self {
            known: known.collect(),
            file,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn survives_damage_and_forgets_the_oldest() {
        let folder = crate::testing::folder("hashes");
        let hashes = Hashes::at(&folder);
        hashes.put([1; 16], [2; 16], None);
        hashes.put([1; 16], [2; 16], Some([3; 32]));
        hashes.put([4; 16], [5; 16], None);
        drop(hashes);

        let path = folder.join("hashes");
        let mut data = fs::read(&path).unwrap();
        data.truncate(data.len() - 7);
        fs::write(&path, data).unwrap();
        let hashes = Hashes::at(&folder);
        assert_eq!(hashes.get(&[1; 16]), Some(([2; 16], Some([3; 32]))));
        assert_eq!(hashes.get(&[4; 16]), None);
        hashes.put([4; 16], [6; 16], None);
        assert_eq!(Hashes::at(&folder).get(&[4; 16]), Some(([6; 16], None)));

        // A hash that isn't what was written is worse than none.
        let mut data = fs::read(&path).unwrap();
        data[RECORD + 40] ^= 1;
        fs::write(&path, data).unwrap();
        let hashes = Hashes::at(&folder);
        assert_eq!(hashes.get(&[1; 16]), Some(([2; 16], None)));
        assert_eq!(hashes.get(&[4; 16]), Some(([6; 16], None)));
        assert_eq!(fs::metadata(&path).unwrap().len(), 2 * RECORD as u64);

        let versions = |n: usize| *(n as u128).to_le_bytes().first_chunk::<16>().unwrap();
        let many: Vec<_> = (0..=MOST)
            .map(|n| record(versions(n), [7; 16], None))
            .collect();
        fs::write(&path, many.as_flattened()).unwrap();
        drop(Hashes::at(&folder));
        let hashes = Hashes::at(&folder);
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            (MOST / 2 * RECORD) as u64
        );
        assert_eq!(hashes.get(&versions(0)), None);
        assert_eq!(hashes.get(&versions(MOST)), Some(([7; 16], None)));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn never_follows_a_link() {
        let folder = crate::testing::folder("redirected");
        std::os::unix::fs::symlink(folder.join("other"), folder.join("hashes")).unwrap();
        assert!(!Hashes::at(&folder).enabled());
        assert!(!folder.join("other").exists());
        fs::remove_dir_all(folder).unwrap();
    }
}

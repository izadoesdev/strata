//! Finds files with the same contents by comparing lengths, then samples, then every byte.
use crate::{
    hashes::{Hash, Hashes, Short},
    mac,
};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::HashMap,
    fs::{File, Metadata},
    io::Read,
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

const SAMPLE: u64 = 16 * 1024;
/// From this length the sample also covers the middle and the end.
const LONG: u64 = 1_000_000;
/// Looking up what is known about a shorter file takes longer than reading it.
const WORTH_KEEPING: u64 = 64 * 1024;

/// A search for duplicates, while it runs and after.
#[derive(Default)]
pub struct Search {
    pub hashes: Hashes,
    pub cancel: AtomicBool,
    /// Files that are settled, whether they have a duplicate or not.
    pub checked: AtomicU64,
    /// Give way to whatever else the Mac is doing.
    pub background: bool,
}

/// Everything about a file that changes when its contents do.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Stamp {
    file: (u64, u64),
    modified: (i64, i64),
    changed: (i64, i64),
    length: u64,
}

impl From<&Metadata> for Stamp {
    fn from(m: &Metadata) -> Self {
        Self {
            file: (m.dev(), m.ino()),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
            length: m.len(),
        }
    }
}

/// An open file that must not change until it has been read.
struct Version {
    file: File,
    stamp: Stamp,
    generation: Option<u32>,
}

impl Version {
    fn open(path: &Path, length: u64) -> Option<Self> {
        let file = File::options()
            .read(true)
            .custom_flags(mac::NO_LINKS | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let info = file.metadata().ok()?;
        (info.is_file() && info.len() == length && !mac::offline(&info)).then(|| Self {
            generation: mac::generation(&file),
            stamp: Stamp::from(&info),
            file,
        })
    }

    fn unchanged(&self) -> bool {
        self.file
            .metadata()
            .is_ok_and(|m| Stamp::from(&m) == self.stamp)
            && (self.generation.is_none() || mac::generation(&self.file) == self.generation)
    }

    /// Identifies this version of the file for good, even after its drive is reconnected.
    fn key(&self) -> Option<Short> {
        let generation = self.generation?;
        let Stamp {
            file: (_, inode),
            modified,
            changed,
            length,
        } = self.stamp;
        let mut key = Sha256::new();
        key.update(mac::volume_id(&self.file)?);
        for n in [inode, length, generation.into()] {
            key.update(n.to_le_bytes());
        }
        for (seconds, nanoseconds) in [modified, changed] {
            key.update(seconds.to_le_bytes());
            key.update(nanoseconds.to_le_bytes());
        }
        Some(*key.finalize().first_chunk().unwrap())
    }
}

impl Search {
    /// Hashes a few samples of a file, and says what is known about all of it.
    fn sample(&self, path: &Path, length: u64) -> Option<(Short, Stamp, Option<Hash>)> {
        let version = Version::open(path, length)?;
        let key = self.key(&version);
        if let Some(known) = key.and_then(|key| self.hashes.get(&key)) {
            return version
                .unchanged()
                .then_some((known.0, version.stamp, known.1));
        }
        let parts = if length < LONG {
            [(0, length.min(SAMPLE)), (0, 0), (0, 0)]
        } else {
            let part = SAMPLE / 4;
            [
                (0, SAMPLE / 2),
                (length / 2 - part / 2, part),
                (length - part, part),
            ]
        };
        let mut hash = Sha256::new();
        let mut buffer = [0; SAMPLE as usize];
        for (start, count) in parts {
            let part = &mut buffer[..count as usize];
            version.file.read_exact_at(part, start).ok()?;
            hash.update(part);
            self.hashes.read.fetch_add(count, Relaxed);
        }
        let hash: Hash = hash.finalize().into();
        let sample = *hash.first_chunk().unwrap();
        version.unchanged().then(|| {
            if let Some(key) = key {
                self.hashes.put(key, sample, None);
            }
            // The sample of a short file is all of it.
            let whole = (length <= SAMPLE).then_some(hash);
            (sample, version.stamp, whole)
        })
    }

    /// Hashes all of a file that hasn't changed since its sample was taken.
    fn whole(&self, path: &Path, sample: Short, stamp: Stamp) -> Option<Hash> {
        let mut version = Version::open(path, stamp.length)?;
        if version.stamp != stamp {
            return None;
        }
        let mut hash = Sha256::new();
        let mut buffer = vec![0; stamp.length.min(256 * 1024) as usize];
        let mut left = stamp.length;
        while left > 0 && !self.cancel.load(Relaxed) {
            let part = &mut buffer[..left.min(256 * 1024) as usize];
            version.file.read_exact(part).ok()?;
            hash.update(&*part);
            left -= part.len() as u64;
            self.hashes.read.fetch_add(part.len() as u64, Relaxed);
        }
        (left == 0 && version.unchanged()).then(|| {
            let hash = hash.finalize().into();
            if let Some(key) = self.key(&version) {
                self.hashes.put(key, sample, Some(hash));
            }
            hash
        })
    }

    fn key(&self, version: &Version) -> Option<Short> {
        let worth = version.stamp.length >= WORTH_KEEPING && self.hashes.enabled();
        worth.then(|| version.key())?
    }

    /// Compares files by length, and passes on each group with the same contents as soon as it is
    /// certain. Returns how many files couldn't be read.
    pub fn run(
        &self,
        mut files: Vec<(u64, u32)>,
        path: impl Fn(u32) -> PathBuf + Sync,
        found: impl Fn(Vec<u32>) + Sync,
    ) -> u64 {
        let background = self.background;
        let threads = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .start_handler(move |_| {
                if background {
                    mac::background();
                }
            })
            .build();
        let Ok(threads) = threads else {
            return files.len() as u64;
        };
        let failed = AtomicU64::new(0);
        threads.install(|| {
            files.par_sort_unstable_by_key(|&(length, _)| Reverse(length));
            files
                .chunk_by(|a, b| a.0 == b.0)
                .take_while(|_| !self.cancel.load(Relaxed))
                .par_bridge()
                .for_each(|files| self.compare(files, &path, &found, &failed));
        });
        failed.into_inner()
    }

    /// Finds the duplicates in files of one length.
    fn compare(
        &self,
        files: &[(u64, u32)],
        path: &(impl Fn(u32) -> PathBuf + Sync),
        found: &(impl Fn(Vec<u32>) + Sync),
        failed: &AtomicU64,
    ) {
        let settled = |count: usize| self.checked.fetch_add(count as u64, Relaxed);
        let length = files[0].0;
        if length == 0 || files.len() == 1 {
            settled(files.len());
            return;
        }
        let at_once = if length < LONG { 16 } else { 1 };
        // A file that can't be read is no reason to stop, unless someone asked to.
        let missed = |read: bool| {
            if !read && !self.cancel.load(Relaxed) {
                failed.fetch_add(1, Relaxed);
            }
        };
        let mut samples: Vec<_> = files
            .par_iter()
            .with_min_len(at_once)
            .filter(|_| !self.cancel.load(Relaxed))
            .filter_map(|&(_, id)| {
                let sample = self.sample(&path(id), length);
                missed(sample.is_some());
                sample.map(|(sample, stamp, whole)| (sample, stamp, id, whole))
            })
            .collect();
        samples.sort_unstable();
        // Two names for one file take no extra space.
        samples.dedup_by_key(|(_, stamp, ..)| stamp.file);
        let same: Vec<_> = samples
            .chunk_by(|a, b| a.0 == b.0)
            .filter(|same| same.len() > 1)
            .collect();
        settled(files.len() - same.iter().map(|same| same.len()).sum::<usize>());
        for same in same {
            let mut whole: Vec<_> = same
                .par_iter()
                .with_min_len(at_once)
                .filter(|_| !self.cancel.load(Relaxed))
                .filter_map(|&(sample, stamp, id, whole)| {
                    let whole = whole.or_else(|| self.whole(&path(id), sample, stamp));
                    missed(whole.is_some());
                    settled(1);
                    whole.map(|whole| (whole, stamp, id))
                })
                .collect();
            whole.sort_unstable();
            // One may have changed while the others were read.
            let still = |(_, stamp, id): &(Hash, Stamp, u32)| {
                let now = path(*id).symlink_metadata();
                now.is_ok_and(|now| Stamp::from(&now) == *stamp)
            };
            for group in whole.chunk_by(|a, b| a.0 == b.0) {
                if group.len() < 2 || self.cancel.load(Relaxed) {
                    continue;
                }
                let group = group.iter().filter(|file| still(file));
                let group: Vec<_> = group.map(|&(.., id)| id).collect();
                if group.len() > 1 {
                    found(group);
                }
            }
        }
    }
}

/// Compares files again right now. Gives those with the same contents the same number, and leaves
/// out any without a copy.
pub fn same(files: Vec<(u64, u32)>, path: impl Fn(u32) -> PathBuf + Sync) -> HashMap<u32, usize> {
    let search = Search {
        hashes: Hashes::open(),
        ..Default::default()
    };
    let same = Mutex::new((0, HashMap::new()));
    search.run(files, path, |group| {
        let (number, same) = &mut *same.lock().unwrap();
        *number += 1;
        same.extend(group.into_iter().map(|id| (id, *number)));
    });
    same.into_inner().unwrap().1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use std::{fs, os::unix::fs::symlink};

    fn run(
        search: &Search,
        files: &[(u64, u32)],
        path: impl Fn(u32) -> PathBuf + Sync,
    ) -> (Vec<Vec<u32>>, u64) {
        let groups = Mutex::new(vec![]);
        let failed = search.run(files.to_vec(), path, |mut group| {
            group.sort_unstable();
            groups.lock().unwrap().push(group);
        });
        let mut groups = groups.into_inner().unwrap();
        groups.sort_unstable();
        (groups, failed)
    }

    #[test]
    fn remembers_versions_and_notices_edits_outside_the_sample() {
        let root = testing::folder("reuse");
        let path = |id: u32| root.join(id.to_string());
        let mut data = vec![4; LONG as usize];
        fs::write(path(1), &data).unwrap();
        fs::write(path(2), &data).unwrap();
        data[500_000] = 8;
        fs::write(path(3), data).unwrap();
        let files = [(LONG, 1), (LONG, 2), (LONG, 3), (LONG + 1, 4)];
        let again = || {
            let search = Search {
                hashes: Hashes::at(&root),
                ..Default::default()
            };
            let (groups, failed) = run(&search, &files, |id| {
                assert_ne!(id, 4, "nothing else has this length");
                path(id)
            });
            assert_eq!(failed, 0);
            let reused = search.hashes.reused.load(Relaxed);
            (groups.len(), reused, search.hashes.read.load(Relaxed))
        };
        assert_eq!(again(), (1, 0, 3 * SAMPLE + 2 * LONG));
        let file = File::options()
            .read(true)
            .write(true)
            .open(path(2))
            .unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        // Some drives don't say when a file has been written to.
        let versions = Version::open(&path(2), LONG).unwrap().key().is_some();
        if versions {
            assert_eq!(again(), (1, 3, 0));
        }
        file.write_all_at(&[7], 100_000).unwrap();
        file.set_modified(modified).unwrap();
        drop(file);
        let changed = again();
        assert_eq!(changed.0, 0);
        if versions {
            assert_eq!(changed, (0, 2, SAMPLE + LONG));
            assert_eq!(again(), (0, 3, 0));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn checks_every_byte_but_only_for_possible_matches() {
        let root = testing::folder("hash");
        let path = |id: u32| root.join(id.to_string());
        let mut data = vec![2; 1_200_000];
        let length = data.len() as u64;
        fs::write(path(1), &data).unwrap();
        fs::write(path(2), &data).unwrap();
        let mut middle = data.clone();
        middle[100_000] = 3;
        fs::write(path(10), &middle).unwrap();
        *data.last_mut().unwrap() = 3;
        fs::write(path(3), &data).unwrap();
        fs::hard_link(path(1), path(4)).unwrap();
        symlink(path(1), path(5)).unwrap();
        fs::write(path(6), b"tiny").unwrap();
        fs::write(path(7), b"tiny").unwrap();
        let mut files: Vec<_> = (1..=5).map(|id| (length, id)).collect();
        files.extend([(4, 6), (4, 7), (4, 8), (9, 9), (length, 10)]);
        let search = Search::default();
        let sample = |id| search.sample(&path(id), length).unwrap();
        assert_ne!(sample(1).0, sample(3).0);
        assert_eq!(sample(1).0, sample(10).0);
        let (groups, failed) = run(&search, &files, path);
        // Which of two names for one file is left doesn't matter.
        assert!(groups[0] == [1, 2] || groups[0] == [2, 4]);
        assert_eq!(groups[1], [6, 7]);
        assert_eq!(failed, 2);
        assert_eq!(search.checked.load(Relaxed), files.len() as u64);

        fs::write(path(2), &data).unwrap();
        assert_eq!(run(&search, &files, path).0, [vec![2, 3], vec![6, 7]]);
        let copies = vec![(length, 2), (length, 3)];
        assert_eq!(same(copies.clone(), path), [(2, 1), (3, 1)].into());
        let before = sample(1);
        fs::rename(path(3), path(1)).unwrap();
        assert!(same(copies, path).is_empty());
        assert!(search.whole(&path(1), before.0, before.1).is_none());

        // Someone writes to the first file while the second is read.
        let edit = |id| {
            if id == 7 {
                fs::write(path(6), b"edit").unwrap();
            }
            path(id)
        };
        assert_eq!(run(&search, &[(4, 6), (4, 7)], edit), (vec![], 0));
        fs::write(path(6), b"tiny").unwrap();

        let stop = |id| {
            search.cancel.store(true, Relaxed);
            path(id)
        };
        assert_eq!(run(&search, &files, stop), (vec![], 0));
        fs::remove_dir_all(root).unwrap();
    }
}

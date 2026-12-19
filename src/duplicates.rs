use crate::{
    bulk::SF_DATALESS,
    cache::{Cache, Digest as Hash},
};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Metadata},
    io::Read,
    os::{
        fd::AsRawFd,
        macos::fs::MetadataExt as _,
        unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

const SAMPLE: u64 = 16 * 1024;
const LARGE: u64 = 1_000_000;
type Stamp = (u64, u64, i64, i64, i64, i64, u64);

fn cache_key(file: &File, stamp: Stamp, version: u32) -> Option<Hash> {
    unsafe extern "C" {
        fn file_volume(fd: libc::c_int, uuid: *mut u8) -> bool;
    }
    let mut uuid = [0; 16];
    if !unsafe { file_volume(file.as_raw_fd(), uuid.as_mut_ptr()) } {
        return None;
    }
    let (dev, inode, mt, mt_ns, ct, ct_ns, len) = stamp;
    let mut key = Sha256::new();
    key.update(b"strata-sha256-v1");
    key.update(uuid);
    for field in [
        dev,
        inode,
        mt as u64,
        mt_ns as u64,
        ct as u64,
        ct_ns as u64,
        len,
        version as u64,
    ] {
        key.update(field.to_le_bytes());
    }
    Some(key.finalize().into())
}

fn generation(file: &File) -> u32 {
    unsafe extern "C" {
        fn file_generation(fd: libc::c_int) -> u32;
    }
    unsafe { file_generation(file.as_raw_fd()) }
}

fn stamp(m: &Metadata) -> Stamp {
    (
        m.dev(),
        m.ino(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
        m.len(),
    )
}

fn unchanged(file: &File, before: Stamp, version: u32) -> bool {
    file.metadata().is_ok_and(|m| stamp(&m) == before)
        && (version == 0 || generation(file) == version)
}

fn hash(
    path: PathBuf,
    size: u64,
    expected: Option<(Stamp, Hash)>,
    cache: &Cache,
    cancel: &AtomicBool,
) -> Option<(Hash, Stamp, Option<Hash>)> {
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    let before = stamp(&meta);
    if !meta.is_file()
        || meta.len() != size
        || meta.st_flags() & SF_DATALESS != 0
        || expected.is_some_and(|(old, _)| old != before)
    {
        return None;
    }

    // For tiny files one read is cheaper than a version probe plus a database lookup.
    let version = if size >= 64 * 1024 && cache.enabled() {
        generation(&file)
    } else {
        0
    };
    let key = if version != 0 {
        cache_key(&file, before, version)
    } else {
        None
    };
    if expected.is_none()
        && let Some(key) = &key
        && let Some((sample, full)) = cache.get(key)
    {
        if !unchanged(&file, before, version) {
            return None;
        }
        cache.stats.reused.fetch_add(1, Relaxed);
        return Some((sample, before, full));
    }
    // Split a fixed budget across the header, middle and end of large files.
    let split = expected.is_none() && size >= LARGE;
    let mut remaining = if expected.is_some() {
        size
    } else if split {
        SAMPLE / 2
    } else {
        size.min(SAMPLE)
    };
    let mut buffer = vec![0; remaining.min(256 * 1024) as usize];
    let mut digest = Sha256::new();
    while remaining > 0 {
        if cancel.load(Relaxed) {
            return None;
        }
        let len = remaining.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..len]).ok()?;
        digest.update(&buffer[..len]);
        cache.stats.bytes_read.fetch_add(len as u64, Relaxed);
        remaining -= len as u64;
    }
    if split {
        let part = SAMPLE / 4;
        for offset in [size / 2 - part / 2, size - part] {
            let buf = &mut buffer[..part as usize];
            file.read_exact_at(buf, offset).ok()?;
            digest.update(buf);
            cache.stats.bytes_read.fetch_add(part, Relaxed);
        }
    }
    if !unchanged(&file, before, version) {
        return None;
    }
    let digest = digest.finalize().into();
    if let Some(key) = key {
        match expected {
            Some((_, sample)) => cache.put(key, sample, Some(digest)),
            None => cache.put(key, digest, None),
        }
    }
    Some((digest, before, None))
}

/// Compare nonempty data forks by logical size, sample, then full SHA-256.
pub fn find(
    candidates: Vec<(u64, u32)>,
    path: impl Fn(u32) -> PathBuf + Sync,
    cache: &Cache,
    cancel: &AtomicBool,
    checked: &AtomicU64,
) -> (Vec<Vec<u32>>, u64) {
    let groups = Mutex::new(Vec::new());
    let failed = find_streaming(candidates, path, cache, cancel, checked, false, |group| {
        groups.lock().unwrap().push(group);
    });
    if cancel.load(Relaxed) {
        (vec![], 0)
    } else {
        (groups.into_inner().unwrap(), failed)
    }
}

/// Publish complete groups as workers verify them. Completion order can differ from size order.
pub fn find_streaming(
    mut candidates: Vec<(u64, u32)>,
    path: impl Fn(u32) -> PathBuf + Sync,
    cache: &Cache,
    cancel: &AtomicBool,
    checked: &AtomicU64,
    background: bool,
    publish: impl Fn(Vec<u32>) + Sync,
) -> u64 {
    if cancel.load(Relaxed) || candidates.is_empty() {
        return 0;
    }
    let Ok(pool) = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .start_handler(move |_| {
            if !background {
                return;
            }
            unsafe extern "C" {
                fn strata_background_worker();
            }
            unsafe { strata_background_worker() }
        })
        .build()
    else {
        return candidates.len() as u64;
    };
    let failed = AtomicU64::new(0);
    pool.install(|| {
        candidates.par_sort_unstable_by_key(|&(size, _)| std::cmp::Reverse(size));
        candidates
            .chunk_by(|a, b| a.0 == b.0)
            .take_while(|_| !cancel.load(Relaxed))
            .par_bridge()
            .for_each(|files| {
                let size = files[0].0;
                if size == 0 || files.len() == 1 {
                    checked.fetch_add(files.len() as u64, Relaxed);
                    return;
                }
                let read = |id, previous| {
                    if cancel.load(Relaxed) {
                        return None;
                    }
                    let result = hash(path(id), size, previous, cache, cancel);
                    if cancel.load(Relaxed) {
                        return None;
                    }
                    if result.is_none() {
                        failed.fetch_add(1, Relaxed);
                    }
                    if previous.is_some() || size <= SAMPLE {
                        checked.fetch_add(1, Relaxed);
                    }
                    result.map(|(digest, stamp, full)| (digest, stamp, id, full))
                };
                let mut samples: Vec<_> = files
                    .par_iter()
                    .with_min_len(if size >= LARGE { 1 } else { 16 })
                    .filter_map(|&(_, id)| read(id, None))
                    .collect();
                samples.sort_unstable();
                samples.dedup_by_key(|(_, s, _, _)| (s.0, s.1));
                let mut eliminated = files.len();
                for same in samples.chunk_by(|a, b| a.0 == b.0).filter(|s| s.len() > 1) {
                    if cancel.load(Relaxed) {
                        return;
                    }
                    if size <= SAMPLE {
                        publish(same.iter().map(|r| r.2).collect());
                        continue;
                    }
                    eliminated -= same.len();
                    let mut full: Vec<_> = same
                        .par_iter()
                        .with_min_len(if size >= LARGE { 1 } else { 16 })
                        .filter_map(|&(sample, state, id, full)| {
                            if let Some(digest) = full {
                                checked.fetch_add(1, Relaxed);
                                Some((digest, state, id, None))
                            } else {
                                read(id, Some((state, sample)))
                            }
                        })
                        .collect();
                    full.sort_unstable();
                    for matches in full.chunk_by(|a, b| a.0 == b.0).filter(|s| s.len() > 1) {
                        if cancel.load(Relaxed) {
                            return;
                        }
                        publish(matches.iter().map(|r| r.2).collect());
                    }
                }
                if size > SAMPLE && !cancel.load(Relaxed) {
                    checked.fetch_add(eliminated as u64, Relaxed);
                }
            });
    });
    failed.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn cache_survives_restart_and_invalidates_edits_outside_the_sample() {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("strata-reuse-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let db = dir.join("cache");
        let path = |id: u32| dir.join(id.to_string());
        let mut data = vec![4; LARGE as usize];
        fs::write(path(1), &data).unwrap();
        fs::write(path(2), &data).unwrap();
        data[500_000] = 8;
        fs::write(path(3), data).unwrap();
        let run = || {
            let cache = Cache::at(Some(&db), Default::default());
            assert!(cache.enabled());
            let (groups, failures) = find(
                vec![(LARGE, 1), (LARGE, 2), (LARGE, 3), (LARGE + 1, 4)],
                |id| {
                    assert_ne!(id, 4);
                    path(id)
                },
                &cache,
                &AtomicBool::default(),
                &AtomicU64::default(),
            );
            assert_eq!(failures, 0);
            (
                groups.len(),
                cache.stats.reused.load(Relaxed),
                cache.stats.bytes_read.load(Relaxed),
            )
        };
        assert_eq!(run(), (1, 0, 3 * SAMPLE + 2 * LARGE));
        let file = File::options()
            .read(true)
            .write(true)
            .open(path(2))
            .unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        let versioned = generation(&file) != 0
            && cache_key(&file, stamp(&file.metadata().unwrap()), generation(&file)).is_some();
        if versioned {
            assert_eq!(run(), (1, 3, 0));
        }
        file.write_all_at(&[7], 100_000).unwrap();
        file.set_modified(modified).unwrap();
        let changed = run();
        assert_eq!(changed.0, 0);
        if versioned {
            assert_eq!(changed, (0, 2, SAMPLE + LARGE));
            assert_eq!(run(), (0, 3, 0));
        }
        drop(file);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn checks_every_byte_but_only_for_possible_matches() {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("strata-hash-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = |id: u32| dir.join(id.to_string());
        let mut data = vec![2; 1_200_000];
        let cache = Cache::default();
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
        let checked = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);
        let mut rows = (1..=5)
            .map(|id| (data.len() as u64, id))
            .collect::<Vec<_>>();
        rows.extend([(4, 6), (4, 7), (4, 8), (9, 9), (data.len() as u64, 10)]);
        let sample = |id| {
            hash(path(id), data.len() as u64, None, &cache, &cancel)
                .unwrap()
                .0
        };
        assert_ne!(sample(1), sample(3));
        assert_eq!(sample(1), sample(10));
        let streamed = Mutex::new(Vec::new());
        let failures = find_streaming(
            rows.clone(),
            path,
            &cache,
            &cancel,
            &checked,
            false,
            |group| {
                streamed.lock().unwrap().push(group);
            },
        );
        let mut groups = streamed.into_inner().unwrap();
        for g in &mut groups {
            g.sort_unstable()
        }
        groups.sort_unstable();
        assert_eq!(groups, [vec![1, 2], vec![6, 7]]);
        assert_eq!(failures, 2);
        assert_eq!(checked.load(Relaxed), rows.len() as u64);
        // Same path and size, changed final byte.
        let repeat = || {
            let mut matches = find(rows.clone(), path, &cache, &cancel, &AtomicU64::default()).0;
            for group in &mut matches {
                group.sort_unstable();
            }
            matches.sort_unstable();
            matches
        };
        assert_eq!(repeat(), groups);
        fs::write(path(2), &data).unwrap();
        assert_eq!(repeat(), [vec![2, 3], vec![6, 7]]);
        let state = stamp(&fs::metadata(path(1)).unwrap());
        fs::rename(path(3), path(1)).unwrap();
        assert!(
            hash(
                path(1),
                data.len() as u64,
                Some((state, [0; 32])),
                &cache,
                &cancel
            )
            .is_none()
        );
        let stop = |id| {
            cancel.store(true, Relaxed);
            path(id)
        };
        assert_eq!(find(rows, stop, &cache, &cancel, &checked), (vec![], 0));
        fs::remove_dir_all(dir).unwrap();
    }
}

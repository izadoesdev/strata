use crate::bulk::SF_DATALESS;
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{File, Metadata},
    io::Read,
    os::{
        fd::AsRawFd,
        macos::fs::MetadataExt as _,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

const PREFIX: u64 = 16 * 1024;
type Stamp = (u64, u64, i64, i64, i64, i64, u64);
type DigestKey = (Stamp, u32);

#[derive(Default)]
pub struct Cache(Mutex<HashMap<DigestKey, [u8; 32]>>);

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

fn hash(
    path: PathBuf,
    size: u64,
    expected: Option<Stamp>,
    cache: &Cache,
    cancel: &AtomicBool,
) -> Option<([u8; 32], Stamp)> {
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
        || expected.is_some_and(|old| old != before)
    {
        return None;
    }

    // Only reuse full hashes of large files. Prefix reads always check the current path.
    let version = if expected.is_some() && size >= 1_000_000 {
        generation(&file)
    } else {
        0
    };
    if version != 0
        && let Some(digest) = cache.0.lock().unwrap().get(&(before, version)).copied()
    {
        return (stamp(&file.metadata().ok()?) == before && generation(&file) == version)
            .then_some((digest, before));
    }
    let mut remaining = if expected.is_some() {
        size
    } else {
        size.min(PREFIX)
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
        remaining -= len as u64;
    }
    if stamp(&file.metadata().ok()?) != before {
        return None;
    }
    let digest = digest.finalize().into();
    if version != 0 {
        if generation(&file) != version {
            return None;
        }
        cache.0.lock().unwrap().insert((before, version), digest);
    }
    Some((digest, before))
}

/// Compare nonempty data forks by logical size, prefix, then full SHA-256.
pub fn find(
    mut candidates: Vec<(u64, u32)>,
    path: impl Fn(u32) -> PathBuf + Sync,
    cache: &Cache,
    cancel: &AtomicBool,
    checked: &AtomicU64,
) -> (Vec<Vec<u32>>, u64) {
    if cancel.load(Relaxed) || candidates.is_empty() {
        return (vec![], 0);
    }
    let Ok(pool) = rayon::ThreadPoolBuilder::new().num_threads(4).build() else {
        return (vec![], candidates.len() as u64);
    };
    let failed = AtomicU64::new(0);
    let groups = pool.install(|| {
        candidates.par_sort_unstable();
        candidates
            .par_chunk_by(|a, b| a.0 == b.0)
            .take_any_while(|_| !cancel.load(Relaxed))
            .flat_map_iter(|files| {
                let size = files[0].0;
                if size == 0 || files.len() == 1 {
                    checked.fetch_add(files.len() as u64, Relaxed);
                    return vec![];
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
                    if previous.is_some() || size <= PREFIX {
                        checked.fetch_add(1, Relaxed);
                    }
                    result.map(|(digest, stamp)| (digest, stamp, id))
                };
                let mut samples: Vec<_> = files
                    .par_iter()
                    .filter_map(|&(_, id)| read(id, None))
                    .collect();
                samples.sort_unstable();
                samples.dedup_by_key(|(_, s, _)| (s.0, s.1));
                let mut groups = vec![];
                let mut eliminated = files.len();
                for same in samples.chunk_by(|a, b| a.0 == b.0).filter(|s| s.len() > 1) {
                    if cancel.load(Relaxed) {
                        return vec![];
                    }
                    if size <= PREFIX {
                        groups.push(same.iter().map(|r| r.2).collect());
                        continue;
                    }
                    eliminated -= same.len();
                    let mut full: Vec<_> = same
                        .par_iter()
                        .filter_map(|&(_, state, id)| read(id, Some(state)))
                        .collect();
                    full.sort_unstable();
                    for matches in full.chunk_by(|a, b| a.0 == b.0).filter(|s| s.len() > 1) {
                        groups.push(matches.iter().map(|r| r.2).collect());
                    }
                }
                if size > PREFIX && !cancel.load(Relaxed) {
                    checked.fetch_add(eliminated as u64, Relaxed);
                }
                groups
            })
            .collect()
    });
    if cancel.load(Relaxed) {
        (vec![], 0)
    } else {
        (groups, failed.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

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
        rows.extend([(4, 6), (4, 7), (4, 8), (9, 9)]);
        let (mut groups, failures) = find(rows.clone(), path, &cache, &cancel, &checked);
        for g in &mut groups {
            g.sort_unstable()
        }
        groups.sort_unstable();
        assert_eq!(groups, [vec![1, 2], vec![6, 7]]);
        assert_eq!(failures, 2);
        assert_eq!(checked.load(Relaxed), rows.len() as u64);
        // Same path, size and sampled prefix, changed final byte.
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
        assert!(hash(path(1), data.len() as u64, Some(state), &cache, &cancel).is_none());
        let stop = |id| {
            cancel.store(true, Relaxed);
            path(id)
        };
        assert_eq!(find(rows, stop, &cache, &cancel, &checked), (vec![], 0));
        fs::remove_dir_all(dir).unwrap();
    }
}

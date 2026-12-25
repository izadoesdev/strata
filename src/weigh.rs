//! How much space really comes back when something goes. Files can share theirs: Bun and Finder
//! make copies that take no space of their own, and pnpm gives one file several names.
use crate::{
    mac::{self, bulk::Reader},
    scan::Entry,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::OsString,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

/// More threads only wait for each other when macOS counts who shares a file.
const THREADS: usize = 4;
static POOL: LazyLock<rayon::ThreadPool> = LazyLock::new(|| {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(THREADS);
    pool.build().expect("a few threads")
});
/// Asking about one file takes a while, so smaller ones that share a part count as all shared.
const WORTH_ASKING: u64 = 1_000_000;

/// What deleting something does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Weight {
    /// The space it uses, with every file counted once.
    pub bytes: u64,
    /// The part of that nothing else uses.
    pub back: u64,
}

/// Weighs all of these together, because some of them may only share space with each other.
/// `seen` counts the files on the way. `None` when it was stopped.
pub fn weigh(paths: &[PathBuf], seen: &AtomicU64, stop: &AtomicBool) -> Option<Weight> {
    let scale = Mutex::new(Scale::default());
    let mut files: HashMap<&Path, HashSet<OsString>> = HashMap::new();
    let mut folders = vec![];
    for path in paths {
        let Ok(info) = path.symlink_metadata() else {
            continue;
        };
        if info.is_dir() {
            folders.push((path.clone(), info.dev()));
        } else if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
            files.entry(folder).or_default().insert(name.to_owned());
        }
    }
    let visit = Visit {
        scale: &scale,
        seen,
        stop,
    };
    POOL.scope(|scope| {
        for (folder, device) in folders {
            scope.spawn(move |scope| visit.folder(scope, folder, device, None));
        }
        for (folder, names) in files {
            let device = folder.symlink_metadata().map_or(0, |info| info.dev());
            scope.spawn(move |scope| visit.folder(scope, folder.to_owned(), device, Some(names)));
        }
    });
    (!stop.load(Relaxed)).then(|| scale.into_inner().unwrap().read())
}

/// A file that shares its space, by any of its names.
#[derive(Clone, Copy)]
struct Copy {
    bytes: u64,
    clone: u64,
    copies: u32,
}

#[derive(Clone, Copy)]
struct Group {
    seen: u32,
    all: u32,
    of: Copy,
}

#[derive(Default)]
struct Scale {
    weight: Weight,
    /// Files with several names, by device and inode.
    names: HashMap<(u64, u64), Group>,
    /// Files that share all of their space, by device and the file they were copied from.
    copies: HashMap<(u64, u64), Group>,
}

fn count(groups: &mut HashMap<(u64, u64), Group>, key: (u64, u64), all: u32, of: Copy) {
    let new = Group { seen: 0, all, of };
    groups.entry(key).or_insert(new).seen += 1;
}

impl Scale {
    fn read(mut self) -> Weight {
        // A file is only gone with its last name.
        for ((device, _), names) in self.names.drain() {
            self.weight.bytes += names.of.bytes;
            if names.seen < names.all {
                continue;
            }
            if names.of.copies > 1 {
                let key = (device, names.of.clone);
                count(&mut self.copies, key, names.of.copies, names.of);
            } else {
                self.weight.back += names.of.bytes;
            }
        }
        let whole = self.copies.values().filter(|group| group.seen >= group.all);
        self.weight.back += whole.map(|group| group.of.bytes).sum::<u64>();
        self.weight
    }
}

#[derive(Clone, Copy)]
struct Visit<'a> {
    scale: &'a Mutex<Scale>,
    seen: &'a AtomicU64,
    stop: &'a AtomicBool,
}

impl<'a> Visit<'a> {
    /// Adds everything in a folder, or only the files with these names.
    fn folder(
        self,
        scope: &rayon::Scope<'a>,
        path: PathBuf,
        device: u64,
        only: Option<HashSet<OsString>>,
    ) {
        thread_local! {
            static BUFFERS: RefCell<(Reader, Vec<(u64, u32, Copy)>)> = RefCell::default();
        }
        if self.stop.load(Relaxed) {
            return;
        }
        BUFFERS.with_borrow_mut(|(reader, shared)| {
            shared.clear();
            let mut weight = Weight::default();
            let mut files = 0;
            // What can't be read stays out, so there is never less space than this says.
            reader
                .read(&path, true, |e: Entry| {
                    if e.offline || only.as_ref().is_some_and(|names| !names.contains(e.name)) {
                        return;
                    }
                    if e.dir {
                        let folder = path.join(e.name);
                        scope.spawn(move |scope| self.folder(scope, folder, device, None));
                        return;
                    }
                    files += 1;
                    if e.links > 1 || e.copies > 1 {
                        let copy = Copy {
                            bytes: e.allocated,
                            clone: e.clone,
                            copies: e.copies,
                        };
                        shared.push((e.inode, e.links, copy));
                        return;
                    }
                    weight.bytes += e.allocated;
                    weight.back += match e.partly {
                        false => e.allocated,
                        true if e.allocated < WORTH_ASKING => 0,
                        true => mac::exclusive(&path.join(e.name)).unwrap_or_default(),
                    };
                })
                .ok();
            self.seen.fetch_add(files, Relaxed);
            let mut scale = self.scale.lock().unwrap();
            scale.weight.bytes += weight.bytes;
            scale.weight.back += weight.back;
            for &(inode, links, copy) in &*shared {
                if links > 1 {
                    count(&mut scale.names, (device, inode), links, copy);
                } else {
                    scale.weight.bytes += copy.bytes;
                    count(&mut scale.copies, (device, copy.clone), copy.copies, copy);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use std::fs;

    fn back(paths: &[&PathBuf]) -> (u64, u64) {
        let paths: Vec<_> = paths.iter().map(|&path| path.clone()).collect();
        let weight = weigh(&paths, &AtomicU64::default(), &AtomicBool::default()).unwrap();
        (weight.bytes, weight.back)
    }

    #[test]
    fn a_file_comes_back_with_its_last_name() {
        let root = testing::folder("weigh");
        let (store, project) = (root.join("store"), root.join("project"));
        fs::create_dir_all(project.join("inside")).unwrap();
        fs::create_dir(&store).unwrap();
        fs::write(store.join("shared"), vec![1; 40_960]).unwrap();
        fs::write(store.join("unused"), vec![2; 8192]).unwrap();
        fs::hard_link(store.join("shared"), project.join("shared")).unwrap();
        fs::hard_link(store.join("shared"), project.join("inside/again")).unwrap();
        fs::write(project.join("own"), vec![3; 4096]).unwrap();
        assert_eq!(back(&[&project]), (45_056, 4096));
        assert_eq!(back(&[&store]), (49_152, 8192));
        assert_eq!(back(&[&store, &project]), (53_248, 53_248));
        assert_eq!(
            back(&[&project.join("own"), &root.join("none")]),
            (4096, 4096)
        );
        assert_eq!(back(&[&project.join("shared")]), (40_960, 0));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn copies_come_back_together() {
        let root = testing::folder("weigh-copies");
        let (cache, project) = (root.join("cache"), root.join("project"));
        fs::create_dir(&cache).unwrap();
        fs::write(cache.join("package"), vec![1; 2_000_000]).unwrap();
        fs::write(cache.join("other"), vec![2; 40_960]).unwrap();
        let copied = std::process::Command::new("/bin/cp")
            .args(["-c", "-R"])
            .args([&cache, &project])
            .status();
        assert!(copied.unwrap().success());
        let all = back(&[&cache]).0;
        assert_eq!(back(&[&cache]), (all, 0));
        assert_eq!(back(&[&project]), (all, 0));
        assert_eq!(back(&[&cache, &project]).1, all);
        // Only the part that was changed is this one's own.
        let changed = fs::File::options()
            .write(true)
            .open(project.join("package"));
        let changed = changed.unwrap();
        std::os::unix::fs::FileExt::write_all_at(&changed, &[9; 4096], 0).unwrap();
        changed.sync_all().unwrap();
        let own = back(&[&project]).1;
        assert!((4096..200_000).contains(&own), "{own}");
        fs::remove_dir_all(root).unwrap();
    }
}

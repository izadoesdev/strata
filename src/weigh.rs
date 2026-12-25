//! How much space really comes back when something goes. Files can share theirs: Finder, Bun and
//! pnpm make copies that take no space of their own, and a file can have several names.
use crate::{
    mac::{self, bulk::Reader},
    scan::Entry,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{OsStr, OsString},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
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

/// What comes back for any choice from things that were weighed together.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Weights {
    /// Space that only each of them has.
    own: Vec<u64>,
    /// Space that several of them share with nothing else, so all of them have to go.
    together: Vec<(Box<[u32]>, u64)>,
    /// The closest one around each, which takes it along.
    around: Vec<Option<u32>>,
    /// What each took at first, without the ones inside it.
    #[serde(skip)]
    first: Vec<u64>,
    /// How much of that is gone since.
    #[serde(skip)]
    lost: Vec<u64>,
}

impl Weights {
    /// Whether these can be about this many things.
    pub fn fit(&self, items: usize) -> bool {
        let known = |item: &u32| (*item as usize) < items;
        self.own.len() == items
            && self.around.len() == items
            && self.around.iter().flatten().all(known)
            && self.together.iter().flat_map(|(items, _)| items).all(known)
    }

    /// Compares what each of these takes now with the first time, so that nothing promises what is
    /// gone since. More `sizes` than these are for what wasn't weighed.
    pub fn follow(&mut self, sizes: &[u64]) {
        let mut now = sizes[..self.own.len()].to_vec();
        for (around, inner) in self.around.iter().zip(sizes) {
            if let Some(around) = *around {
                let around = &mut now[around as usize];
                *around = around.saturating_sub(*inner);
            }
        }
        if self.first.is_empty() {
            // Some of it may be gone since it was weighed.
            let first = now.iter().zip(&self.own);
            self.first = first.map(|(&now, &own)| now.max(own)).collect();
        }
        let lost = self.first.iter().zip(&now);
        self.lost = lost
            .map(|(first, &now)| first.saturating_sub(now))
            .collect();
    }

    /// What this one gives back by itself, if it was weighed.
    pub fn alone(&self, item: usize) -> Option<u64> {
        (item < self.own.len()).then(|| self.back(|chosen| chosen == item))
    }

    /// What these give back together, if all of them were weighed.
    pub fn together(&self, items: impl IntoIterator<Item = usize>) -> Option<u64> {
        let mut goes = vec![false; self.own.len()];
        for item in items {
            *goes.get_mut(item)? = true;
        }
        Some(self.back(|item| goes[item]))
    }

    /// What the chosen ones give back together.
    pub fn back(&self, chosen: impl Fn(usize) -> bool) -> u64 {
        let around = |item: &u32| self.around[*item as usize];
        let goes = |item| std::iter::successors(Some(item), around).any(|i| chosen(i as usize));
        let goes: Vec<bool> = (0..self.own.len() as u32).map(goes).collect();
        // What is gone counts as its own first. Nobody knows which of the sets had the rest, so
        // each of them loses it.
        let lost = |item: usize| self.lost.get(item).map_or(0, |&lost| lost);
        let rest = |&item: &u32| lost(item as usize).saturating_sub(self.own[item as usize]);
        let own = self.own.iter().enumerate().filter(|&(item, _)| goes[item]);
        let own = own.map(|(item, back)| back.saturating_sub(lost(item)));
        let together = self.together.iter();
        let together = together.filter(|(items, _)| items.iter().all(|&item| goes[item as usize]));
        let together =
            together.map(|(items, back)| back.saturating_sub(items.iter().map(rest).sum()));
        own.sum::<u64>() + together.sum::<u64>()
    }
}

/// Weighs all of these. `seen` counts the files on the way. `None` when someone wanted to `stop`
/// before the end.
pub fn weigh(
    items: &[PathBuf],
    seen: &AtomicU64,
    stop: &(dyn Fn() -> bool + Sync),
) -> Option<Weights> {
    let scale = Mutex::new(Scale::new(items.len()));
    let mut files: HashMap<&Path, HashMap<OsString, u32>> = HashMap::new();
    let mut folders = vec![];
    for (item, path) in (0..).zip(items) {
        let Ok(info) = path.symlink_metadata() else {
            continue;
        };
        if info.is_dir() {
            folders.push((path.clone(), info.dev(), item));
        } else if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
            files
                .entry(folder)
                .or_default()
                .insert(name.to_owned(), item);
        }
    }
    // Something inside another one is weighed by itself, and only then.
    let numbers: HashMap<&Path, u32> = items.iter().map(PathBuf::as_path).zip(0..).collect();
    let around = |path: &PathBuf| {
        let mut around = path.ancestors().skip(1);
        around.find_map(|folder| numbers.get(folder).copied())
    };
    let around: Vec<_> = items.iter().map(around).collect();
    let mut apart: HashMap<&Path, Vec<&OsStr>> = HashMap::new();
    for (path, _) in items
        .iter()
        .zip(&around)
        .filter(|(_, around)| around.is_some())
    {
        if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
            apart.entry(folder).or_default().push(name);
        }
    }
    let visit = Visit {
        scale: &scale,
        apart: &apart,
        seen,
        stop,
    };
    POOL.scope(|scope| {
        for (folder, device, item) in folders {
            scope.spawn(move |scope| visit.folder(scope, folder, device, Only::Everything(item)));
        }
        for (folder, names) in files {
            let device = folder.symlink_metadata().map_or(0, |info| info.dev());
            let folder = folder.to_owned();
            scope.spawn(move |scope| visit.folder(scope, folder, device, Only::Files(names)));
        }
    });
    (!stop()).then(|| Weights {
        around,
        ..scale.into_inner().unwrap().read()
    })
}

/// What belongs to which item in a folder.
enum Only {
    Everything(u32),
    Files(HashMap<OsString, u32>),
}

/// A file that shares its space, by any of its names.
#[derive(Clone, Copy)]
struct Copy {
    bytes: u64,
    clone: u64,
    copies: u32,
}

/// Names of one file, or files with the same space.
#[derive(Clone, Copy)]
struct Group {
    seen: u32,
    all: u32,
    /// The items that these are in.
    items: Set,
    of: Copy,
}

struct Scale {
    /// What comes back when all items of a set go.
    back: Vec<u64>,
    sets: Sets,
    /// Files with several names, by device and inode.
    names: HashMap<(u64, u64), Group>,
    /// Files that share all of their space, by device and the file they were copied from.
    copies: HashMap<(u64, u64), Group>,
}

impl Scale {
    fn new(items: usize) -> Self {
        Self {
            back: vec![0; items],
            sets: Sets::new(items),
            names: HashMap::new(),
            copies: HashMap::new(),
        }
    }

    fn add(&mut self, items: Set, bytes: u64) {
        let set = items as usize;
        if set >= self.back.len() {
            self.back.resize(set + 1, 0);
        }
        self.back[set] += bytes;
    }

    fn read(mut self) -> Weights {
        // A file is only gone with its last name, and its space with the last file that uses it.
        for ((device, _), names) in std::mem::take(&mut self.names) {
            if names.seen < names.all {
                continue;
            }
            if names.of.copies > 1 {
                let key = (device, names.of.clone);
                let of = names.of;
                count(
                    &mut self.copies,
                    &mut self.sets,
                    key,
                    of.copies,
                    of,
                    names.items,
                );
            } else {
                self.add(names.items, names.of.bytes);
            }
        }
        for group in std::mem::take(&mut self.copies).into_values() {
            if group.seen >= group.all {
                self.add(group.items, group.of.bytes);
            }
        }
        let mut sets = self.sets.all.into_iter();
        let mut back = self.back.into_iter();
        let own = back.by_ref().take(self.sets.items).collect();
        let sets = sets.by_ref().skip(self.sets.items);
        let mut together: Vec<_> = sets.zip(back).filter(|&(_, back)| back > 0).collect();
        together.sort_unstable();
        Weights {
            own,
            together,
            ..Weights::default()
        }
    }
}

fn count(
    groups: &mut HashMap<(u64, u64), Group>,
    sets: &mut Sets,
    key: (u64, u64),
    all: u32,
    of: Copy,
    items: Set,
) {
    let new = Group {
        seen: 0,
        all,
        items,
        of,
    };
    let group = groups.entry(key).or_insert(new);
    group.seen += 1;
    group.items = sets.both(group.items, items);
}

/// A set of items, by its number. The first ones are each item by itself.
type Set = u32;

/// Every set of items that shares something. There are few, and very many files have the same.
struct Sets {
    items: usize,
    all: Vec<Box<[u32]>>,
    numbers: HashMap<Box<[u32]>, Set>,
    both: HashMap<(Set, Set), Set>,
}

impl Sets {
    fn new(items: usize) -> Self {
        let all: Vec<Box<[u32]>> = (0..items as u32).map(|item| [item].into()).collect();
        Self {
            items,
            numbers: all.iter().cloned().zip(0..).collect(),
            all,
            both: HashMap::new(),
        }
    }

    /// The set with everything in either of these.
    fn both(&mut self, a: Set, b: Set) -> Set {
        if a == b {
            return a;
        }
        let key = (a.min(b), a.max(b));
        if let Some(&both) = self.both.get(&key) {
            return both;
        }
        let mut items = [&*self.all[a as usize], &*self.all[b as usize]].concat();
        items.sort_unstable();
        items.dedup();
        let items: Box<[u32]> = items.into();
        let next = self.all.len() as Set;
        let set = *self.numbers.entry(items.clone()).or_insert(next);
        if set == next {
            self.all.push(items);
        }
        self.both.insert(key, set);
        set
    }
}

#[derive(Clone, Copy)]
struct Visit<'a> {
    scale: &'a Mutex<Scale>,
    /// Items inside others, by the folder they are in.
    apart: &'a HashMap<&'a Path, Vec<&'a OsStr>>,
    seen: &'a AtomicU64,
    stop: &'a (dyn Fn() -> bool + Sync),
}

impl<'a> Visit<'a> {
    fn folder(self, scope: &rayon::Scope<'a>, path: PathBuf, device: u64, only: Only) {
        type Shared = Vec<(u64, u32, Copy, u32)>;
        thread_local! {
            static BUFFERS: RefCell<(Reader, Shared)> = RefCell::default();
        }
        if (self.stop)() {
            return;
        }
        let apart = self.apart.get(&*path).map_or(&[][..], |names| names);
        BUFFERS.with_borrow_mut(|(reader, shared)| {
            shared.clear();
            let mut own: HashMap<u32, u64> = HashMap::new();
            let mut files = 0;
            // What can't be read stays out, so there is never less space than this says.
            reader
                .read(&path, true, |e: Entry| {
                    let item = match &only {
                        Only::Everything(_) if apart.contains(&e.name) => None,
                        Only::Everything(item) => Some(item),
                        Only::Files(names) => names.get(e.name),
                    };
                    let Some(&item) = item.filter(|_| !e.offline) else {
                        return;
                    };
                    if e.dir {
                        let folder = path.join(e.name);
                        scope.spawn(move |scope| {
                            self.folder(scope, folder, device, Only::Everything(item));
                        });
                        return;
                    }
                    files += 1;
                    if e.links > 1 || e.copies > 1 {
                        let copy = Copy {
                            bytes: e.allocated,
                            clone: e.clone,
                            copies: e.copies,
                        };
                        shared.push((e.inode, e.links, copy, item));
                        return;
                    }
                    *own.entry(item).or_default() += match e.partly {
                        false => e.allocated,
                        true if e.allocated < WORTH_ASKING => 0,
                        true => mac::exclusive(&path.join(e.name)).unwrap_or_default(),
                    };
                })
                .ok();
            self.seen.fetch_add(files, Relaxed);
            let mut scale = self.scale.lock().unwrap();
            let scale = &mut *scale;
            for (item, back) in own {
                scale.add(item, back);
            }
            for &(inode, links, copy, item) in &*shared {
                let (groups, key, all) = if links > 1 {
                    (&mut scale.names, inode, links)
                } else {
                    (&mut scale.copies, copy.clone, copy.copies)
                };
                count(groups, &mut scale.sets, (device, key), all, copy, item);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use std::fs;

    fn weights(items: &[PathBuf]) -> Weights {
        weigh(items, &AtomicU64::default(), &|| false).unwrap()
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
        fs::write(root.join("file"), vec![4; 4096]).unwrap();
        let items = [store, project.clone(), root.join("file"), root.join("none")];
        let all = weights(&items);
        assert_eq!(
            [0, 1, 2, 3].map(|item| all.alone(item).unwrap()),
            [8192, 4096, 4096, 0]
        );
        assert_eq!(all.back(|item| item < 2), 53_248);
        assert_eq!(all.back(|item| item > 0), 8192);
        assert_eq!(all.back(|_| true), 57_344);
        // What is inside another one goes with it, and only counts once.
        let nested = [project.clone(), project.join("inside"), project.join("own")];
        let nested = weights(&nested);
        assert_eq!(
            [0, 1, 2].map(|item| nested.alone(item).unwrap()),
            [4096, 0, 4096]
        );
        assert_eq!(nested.back(|_| true), 4096);
        // One name of three isn't enough.
        assert_eq!(weights(&[project.join("shared")]).alone(0), Some(0));
        assert_eq!(weigh(&items, &AtomicU64::default(), &|| true), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_is_gone_does_not_come_back_again() {
        // The second one is inside the first, which shares something with the third.
        let weighed = Weights {
            own: vec![50, 20, 30],
            together: vec![([0, 2].into(), 10)],
            around: vec![None, Some(0), None],
            ..Default::default()
        };
        let back = |sizes: &[[u64; 3]]| {
            let mut weights = weighed.clone();
            sizes.iter().for_each(|sizes| weights.follow(sizes));
            let alone = [0, 1, 2].map(|item| weights.alone(item).unwrap());
            (alone, weights.back(|_| true))
        };
        let before = [80, 20, 30];
        assert_eq!(back(&[before]), ([70, 20, 30], 110));
        // What the inner one loses isn't missing twice.
        assert_eq!(back(&[before, [65, 5, 30]]), ([55, 5, 30], 95));
        assert_eq!(back(&[before, [60, 0, 30]]), ([50, 0, 30], 90));
        // More than its own is gone, so that is from what they share.
        assert_eq!(back(&[before, [25, 20, 30]]), ([20, 20, 30], 55));
        // A build empties a folder and fills it again.
        assert_eq!(back(&[before, [20, 20, 0], [95, 20, 30]]), back(&[before]));
        // It got smaller after it was weighed, and before anyone heard of the result.
        assert_eq!(back(&[[40, 20, 30]]), ([40, 20, 30], 80));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn copies_come_back_together() {
        let root = testing::folder("weigh-copies");
        let [cache, one, two] = ["cache", "one", "two"].map(|name| root.join(name));
        fs::create_dir(&cache).unwrap();
        fs::write(cache.join("package"), vec![1; 2_000_000]).unwrap();
        fs::write(cache.join("other"), vec![2; 40_960]).unwrap();
        let all = weights(std::slice::from_ref(&cache)).alone(0).unwrap();
        assert!(all >= 2_040_960);
        for copy in [&one, &two] {
            let copied = std::process::Command::new("/bin/cp")
                .args(["-c", "-R"])
                .args([&cache, copy])
                .status();
            assert!(copied.unwrap().success());
        }
        let items = [cache, one.clone(), two];
        let shared = weights(&items);
        assert_eq!([0, 1, 2].map(|item| shared.alone(item)), [Some(0); 3]);
        assert_eq!(shared.back(|item| item != 1), 0);
        assert_eq!(shared.back(|_| true), all);
        // Only the part that was changed is this one's own.
        let changed = fs::File::options().write(true).open(one.join("package"));
        let changed = changed.unwrap();
        std::os::unix::fs::FileExt::write_all_at(&changed, &[9; 4096], 0).unwrap();
        changed.sync_all().unwrap();
        let own = weights(&items).alone(1).unwrap();
        assert!((4096..200_000).contains(&own), "{own}");
        fs::remove_dir_all(root).unwrap();
    }
}

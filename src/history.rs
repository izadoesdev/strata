//! What takes more or less space than before: compared with what Strata remembers from an earlier
//! day, or else going by when things came.
use crate::{
    index::{DATA, Index, LARGE, Type},
    kind::Kind,
    known::What,
    mac, saved,
    text::visible,
};
use std::{
    cmp::Reverse,
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
};

/// Less than this isn't worth mentioning.
const LEAST: u64 = 1_000_000;

/// Remembers how large everything on the whole disk is, once a day.
pub fn remember(index: &Index) {
    if !index.stopped && index.roots.iter().any(|&root| index.name(root) == DATA) {
        saved::remember(|| index.outline(LARGE));
    }
}

/// How large everything was at that time, or as soon after as Strata knows. Only if that includes
/// the places of this index.
pub fn before(since: u32, index: &Index) -> Option<Index> {
    let then = saved::remembered(since)?;
    let known = |&root: &u32| then.locate(&index.path(root)).is_some();
    index.roots.iter().all(known).then_some(then)
}

/// Something that takes more or less space than before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub path: PathBuf,
    /// Where it is now, unless it is gone.
    pub id: Option<u32>,
    pub kind: Kind,
    pub what: What,
    pub before: u64,
    pub after: u64,
}

impl Difference {
    pub fn by(&self) -> i64 {
        self.after as i64 - self.before as i64
    }
}

/// What changed, the most first. Without a `then`, this only knows about what came since that
/// time.
pub fn differences(now: &Index, then: Option<&Index>, since: u32) -> Vec<Difference> {
    let compare = Compare { now, then, since };
    let changes: Vec<_> = now
        .roots
        .iter()
        .map(|&root| {
            let before = then.and_then(|then| then.locate(&now.path(root)));
            let before = before.filter(|&(_, exact)| exact).map(|(id, _)| id);
            (compare.change(Some(root), before), visible(&now.path(root)))
        })
        .collect();
    let turnover: u64 = changes.iter().map(|(change, _)| change.turnover).sum();
    let mut found = vec![];
    for (change, path) in changes {
        compare.split(change, path, LEAST.max(turnover / 22), &mut found);
    }
    found.retain(|difference| difference.by().unsigned_abs() >= LEAST);
    found.sort_by_key(|difference| Reverse(difference.by().unsigned_abs()));
    found
}

struct Compare<'a> {
    now: &'a Index,
    then: Option<&'a Index>,
    since: u32,
}

/// How something changed.
#[derive(Default)]
struct Change {
    now: Option<u32>,
    then: Option<u32>,
    before: u64,
    after: u64,
    /// What was added and what was taken away. Those can cancel each other out.
    turnover: u64,
    inside: Vec<Change>,
}

impl Compare<'_> {
    fn change(&self, now: Option<u32>, then: Option<u32>) -> Change {
        let mut change = Change {
            now,
            then,
            before: self.then.zip(then).map_or(0, |(index, id)| index[id].bytes),
            after: now.map_or(0, |id| self.now[id].bytes),
            ..Default::default()
        };
        let inside = match (now, self.then.zip(then)) {
            (Some(now), Some((old, then))) if self.now[now].dir() => self.compared(now, old, then),
            // It was there already, so only what came into it since is new.
            (Some(id), None) if self.then.is_none() && !self.came(id) => {
                let inside = self.now[id].children().map(|id| (Some(id), None));
                change.before = change.after;
                inside.collect()
            }
            _ => vec![],
        };
        let inside = inside.into_iter().map(|(now, then)| self.change(now, then));
        change.inside = inside.filter(|inside| inside.turnover > 0).collect();
        if self.then.is_none() {
            let made: u64 = change
                .inside
                .iter()
                .map(|inside| inside.after - inside.before)
                .sum();
            change.before = change.before.saturating_sub(made);
        }
        let inside: u64 = change.inside.iter().map(|inside| inside.turnover).sum();
        change.turnover = inside.max(change.before.abs_diff(change.after));
        change
    }

    /// Whether something in here wasn't on the disk before, going by its dates.
    fn came(&self, id: u32) -> bool {
        let index = self.now;
        let node = &index[id];
        if node.parent == id {
            return false;
        }
        let since = |id: u32| {
            let added = || mac::added(&index.path(id));
            index[id].created >= self.since || added().is_some_and(|time| time >= self.since)
        };
        // A folder that was only moved still has what came into it before.
        let mut inside = node.children().filter(|&id| index[id].ty != Type::Small);
        node.created >= self.since || node.bytes >= LEAST && since(id) && inside.all(since)
    }

    /// Everything in a folder, with what it was then.
    fn compared(&self, now: u32, old: &Index, then: u32) -> Vec<(Option<u32>, Option<u32>)> {
        let index = self.now;
        let was = old[then].children().filter(|&id| old[id].ty != Type::Small);
        let mut was: HashMap<&OsStr, u32> = was.map(|id| (old.name(id), id)).collect();
        let is = index[now]
            .children()
            .filter(|&id| index[id].ty != Type::Small);
        let mut inside = vec![];
        for id in is {
            let before = was.remove(index.name(id));
            // Smaller things weren't remembered, so they may not be new.
            if before.is_some() || index[id].bytes >= LARGE {
                inside.push((Some(id), before));
            }
        }
        inside.extend(was.into_values().map(|gone| (None, Some(gone))));
        inside
    }

    /// Goes into the folders where most of it happened, until what is left are recognisable
    /// things.
    fn split(&self, change: Change, path: PathBuf, least: u64, found: &mut Vec<Difference>) {
        let (index, id) = match (change.now, self.then.zip(change.then)) {
            (Some(id), _) => (self.now, id),
            (None, Some((then, id))) => (then, id),
            _ => return,
        };
        let node = &index[id];
        let mut difference = Difference {
            path,
            id: change.now,
            kind: node.kind,
            what: node.what,
            before: change.before,
            after: change.after,
        };
        if node.plain() && change.turnover >= least {
            for inside in change.inside {
                difference.before = difference.before.saturating_sub(inside.before);
                difference.after = difference.after.saturating_sub(inside.after);
                let path = difference.path.join(self.name(&inside));
                self.split(inside, path, least, found);
            }
        }
        // For a folder that was split, this is about the small files directly in it.
        found.push(difference);
    }

    fn name(&self, change: &Change) -> &Path {
        let name = match (change.now, self.then.zip(change.then)) {
            (Some(id), _) => self.now.name(id),
            (None, Some((then, id))) => then.name(id),
            _ => OsStr::new(""),
        };
        Path::new(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scan::scan, testing, text::unix_now};
    use std::{fs, sync::Arc, thread, time::Duration};

    const SIZE: usize = 12_000_000;

    fn read(root: &Path) -> Index {
        scan(&[root.to_owned()], None, &Arc::default(), None).unwrap()
    }

    /// The path and the difference in units of `SIZE` of everything that changed.
    fn shown(root: &Path, found: Vec<Difference>) -> Vec<(String, i64)> {
        let line = |found: &Difference| {
            let path = found.path.strip_prefix(root).unwrap();
            let by = found.by() as f64 / SIZE as f64;
            (path.display().to_string(), by.round() as i64)
        };
        let mut lines: Vec<_> = found.iter().map(line).collect();
        lines.sort_unstable();
        lines
    }

    #[test]
    fn finds_what_grew_shrank_came_and_went() {
        let root = testing::folder("history");
        let write = |path: &str, times: usize| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![1; times * SIZE]).unwrap();
        };
        write("films/one.mov", 1);
        write("films/two.mov", 1);
        write("app/node_modules/package/index.js", 1);
        write("disk.img", 1);
        write("same/file", 2);
        write("tiny", 0);
        let then = read(&root).outline(LARGE);
        assert_eq!(then[then.roots[0]].bytes, read(&root).total());

        fs::remove_file(root.join("films/two.mov")).unwrap();
        write("films/three.mov", 1);
        write("app/node_modules/package/index.js", 3);
        write("disk.img", 2);
        write("new/folder/file", 2);
        fs::remove_dir_all(root.join("same")).unwrap();
        let now = read(&root);
        let expected = [
            ("app/node_modules", 2),
            ("disk.img", 1),
            ("films/three.mov", 1),
            ("films/two.mov", -1),
            ("new", 2),
            ("same", -2),
        ];
        let expected = expected.map(|(path, by)| (path.to_owned(), by));
        assert_eq!(shown(&root, differences(&now, Some(&then), 0)), expected);
        assert_eq!(differences(&now, Some(&now.outline(LARGE)), 0), []);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn goes_by_dates_until_there_is_something_to_compare_with() {
        let root = testing::folder("history-dates");
        fs::create_dir_all(root.join("app/node_modules")).unwrap();
        fs::write(root.join("app/node_modules/old"), vec![1; SIZE]).unwrap();
        fs::write(root.join("old"), vec![1; SIZE]).unwrap();
        fs::create_dir_all(root.join("from/moved")).unwrap();
        fs::write(root.join("from/moved/file"), vec![1; SIZE]).unwrap();
        thread::sleep(Duration::from_millis(1100));
        let since = unix_now() as u32;
        fs::write(root.join("app/node_modules/new"), vec![1; SIZE]).unwrap();
        fs::create_dir_all(root.join("work/inside")).unwrap();
        fs::write(root.join("work/inside/file"), vec![1; 2 * SIZE]).unwrap();
        fs::rename(root.join("from/moved"), root.join("moved")).unwrap();
        fs::create_dir(root.join("unpacked")).unwrap();
        fs::write(root.join("unpacked/file"), vec![1; 3 * SIZE]).unwrap();
        testing::rest(&root.join("unpacked"), 400);
        let found = differences(&read(&root), None, since);
        let expected = [("app/node_modules", 1), ("unpacked", 3), ("work", 2)];
        let expected = expected.map(|(path, by)| (path.to_owned(), by));
        assert_eq!(shown(&root, found), expected);
        fs::remove_dir_all(root).unwrap();
    }
}

//! Remembers what Strata moved to the Trash, so that it can go back or be deleted for good.
use crate::{mac, saved, scan::Change};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, ErrorKind, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// Something that Strata moved to the Trash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trashed {
    /// When, in milliseconds since 1970. Things that went together have the same.
    pub time: u64,
    pub from: PathBuf,
    pub to: PathBuf,
    pub inode: u64,
    /// Roughly what comes back when it is deleted.
    pub frees: u64,
}

/// What became of some of them.
#[derive(Debug, Default)]
pub struct Outcome {
    pub done: Vec<Trashed>,
    /// The folders that are different now.
    pub changes: Vec<Change>,
    pub failed: Vec<(PathBuf, String)>,
}

pub struct Journal {
    file: PathBuf,
}

impl Journal {
    pub fn open() -> Option<Self> {
        let file = saved::support()?.join("moved.jsonl");
        Some(Self { file })
    }

    pub fn add(&self, item: &Trashed) -> io::Result<()> {
        // Its own line, even when the last one was never finished.
        let line = [b"\n", &*serde_json::to_vec(item)?, b"\n"].concat();
        let _alone = self.alone();
        let file = File::options()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&self.file);
        file?.write_all(&line)
    }

    /// Everything that is still in the Trash, or may be. The last things to go come last.
    pub fn all(&self) -> Vec<Trashed> {
        self.read().unwrap_or_default()
    }

    fn read(&self) -> io::Result<Vec<Trashed>> {
        let data = fs::read(&self.file)?;
        let lines = data.split(|&byte| byte == b'\n');
        let items = lines.filter_map(|line| serde_json::from_slice(line).ok());
        Ok(items.filter(|item| !gone(item)).collect())
    }

    /// Keeps other windows and commands from writing here until this is dropped.
    fn alone(&self) -> Option<File> {
        let folder = File::open(self.file.parent()?).ok()?;
        folder.lock().ok()?;
        Some(folder)
    }

    /// The things that went last, all at once.
    pub fn last(&self) -> Vec<Trashed> {
        let mut all = self.all();
        let time = all.last().map(|item| item.time);
        all.retain(|item| Some(item.time) == time);
        all
    }

    /// Moves things back to where they were.
    pub fn undo(&self, items: Vec<Trashed>) -> Outcome {
        self.each(items, |item| {
            if let Some(folder) = item.from.parent() {
                fs::create_dir_all(folder)?;
            }
            mac::rename_new(&item.to, &item.from)
        })
    }

    /// Deletes things for good.
    pub fn empty(&self, items: Vec<Trashed>) -> Outcome {
        self.each(items, |item| delete(&item.to))
    }

    fn each(
        &self,
        items: Vec<Trashed>,
        act: impl Fn(&Trashed) -> io::Result<()> + Sync,
    ) -> Outcome {
        let results: Vec<_> = items
            .into_par_iter()
            .map(|item| {
                let result = still(&item).and_then(|()| act(&item));
                (item, result)
            })
            .collect();
        let mut outcome = Outcome::default();
        let mut folders = HashSet::new();
        for (item, result) in results {
            match result {
                Ok(()) => {
                    let both = [item.from.parent(), item.to.parent()];
                    folders.extend(both.into_iter().flatten().map(Path::to_owned));
                    outcome.done.push(item);
                }
                Err(error) => outcome.failed.push((item.from, reason(&error))),
            }
        }
        let change = |path| Change { path, deep: false };
        outcome.changes = folders.into_iter().map(change).collect();
        self.tidy().ok();
        outcome
    }

    /// Forgets what isn't in the Trash any more.
    fn tidy(&self) -> io::Result<()> {
        let _alone = self.alone();
        let mut lines = vec![];
        for item in self.read()? {
            serde_json::to_writer(&mut lines, &item)?;
            lines.push(b'\n');
        }
        saved::replace(&self.file, &lines)
    }
}

/// Whether something certainly isn't in the Trash any more. macOS can refuse to say.
fn gone(item: &Trashed) -> bool {
    match item.to.symlink_metadata() {
        Ok(info) => info.ino() != item.inode,
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

/// Makes sure that this is what was moved, and that it is in the Trash.
fn still(item: &Trashed) -> io::Result<()> {
    let folder = item.to.parent().ok_or(ErrorKind::NotFound)?;
    let trash = |part| part == ".Trash" || part == ".Trashes";
    // A link could lead to anything, such as where someone put it back by themselves.
    let inside = folder.iter().any(trash) && folder.canonicalize()? == folder;
    if inside && item.to.symlink_metadata()?.ino() == item.inode {
        return Ok(());
    }
    Err(ErrorKind::NotFound.into())
}

fn reason(error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::PermissionDenied => "macOS only lets apps with Full Disk Access do this. \
             Allow it in System Settings, or do it in Finder."
            .into(),
        ErrorKind::AlreadyExists => "Something else is there now.".into(),
        ErrorKind::NotFound => "It isn’t in the Trash any more.".into(),
        _ => error.to_string(),
    }
}

fn delete(path: &Path) -> io::Result<()> {
    if !path.symlink_metadata()?.is_dir() {
        return fs::remove_file(path);
    }
    let result = delete_folder(path);
    if !matches!(&result, Err(error) if error.kind() == ErrorKind::PermissionDenied) {
        return result;
    }
    // Go and some others make folders that nobody may delete anything from.
    unlock(path)?;
    delete_folder(path)
}

/// Several folders at once, because one thread spends most of its time waiting.
fn delete_folder(path: &Path) -> io::Result<()> {
    let items: Vec<_> = fs::read_dir(path)?.collect::<Result<_, _>>()?;
    items.into_par_iter().try_for_each(|item| {
        if item.file_type()?.is_dir() {
            fs::remove_dir_all(item.path())
        } else {
            fs::remove_file(item.path())
        }
    })?;
    fs::remove_dir(path)
}

fn unlock(folder: &Path) -> io::Result<()> {
    let mut mode = folder.symlink_metadata()?.permissions();
    mode.set_mode(mode.mode() | 0o700);
    fs::set_permissions(folder, mode)?;
    for item in fs::read_dir(folder)? {
        let item = item?;
        if item.file_type()?.is_dir() {
            unlock(&item.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    /// Something in a Trash that only this test has.
    fn trashed(root: &Path, name: &str, time: u64) -> Trashed {
        let (from, to) = (root.join("work").join(name), root.join(".Trash").join(name));
        fs::create_dir_all(to.join("inside")).unwrap();
        fs::write(to.join("inside/file"), name).unwrap();
        let inode = to.metadata().unwrap().ino();
        Trashed {
            time,
            from,
            to,
            inode,
            frees: 4096,
        }
    }

    #[test]
    fn puts_back_what_went_last_and_nothing_else() {
        let root = testing::folder("journal");
        let journal = Journal {
            file: root.join("moved.jsonl"),
        };
        assert!(journal.last().is_empty());
        let [first, second, third] = ["a", "b", "c"].map(|name| trashed(&root, name, 5));
        let first = Trashed { time: 1, ..first };
        for item in [&first, &second, &third] {
            journal.add(item).unwrap();
        }
        assert_eq!(journal.last(), [second.clone(), third.clone()]);

        // Something new is where one of them was.
        fs::create_dir_all(&third.from).unwrap();
        let outcome = journal.undo(journal.last());
        assert_eq!(outcome.done, std::slice::from_ref(&second));
        assert_eq!(outcome.failed[0].1, "Something else is there now.");
        assert_eq!(fs::read(second.from.join("inside/file")).unwrap(), b"b");
        assert_eq!(journal.all(), [first.clone(), third.clone()]);

        // Someone took it out of the Trash, and something else has its name now.
        fs::rename(&third.to, root.join("elsewhere")).unwrap();
        fs::create_dir_all(&third.to).unwrap();
        assert_eq!(journal.last(), std::slice::from_ref(&first));
        assert!(journal.empty(vec![third.clone()]).done.is_empty() && third.to.exists());

        // Folders that nobody may change can still be deleted.
        let locked = fs::Permissions::from_mode(0o500);
        fs::set_permissions(first.to.join("inside"), locked).unwrap();
        let outcome = journal.empty(journal.all());
        assert_eq!((outcome.done.len(), outcome.failed.len()), (1, 0));
        assert!(!first.to.exists() && journal.all().is_empty());

        // The Trash is a link to where someone put something back.
        let back = trashed(&root, "d", 9);
        let (trash, real) = (root.join(".Trash"), root.join("real"));
        fs::rename(&trash, &real).unwrap();
        std::os::unix::fs::symlink(&real, &trash).unwrap();
        let outcome = journal.empty(vec![back.clone()]);
        assert!(outcome.done.is_empty() && back.to.exists());
        assert_eq!(outcome.failed[0].1, "It isn’t in the Trash any more.");

        // Only what is in the Trash.
        let astray = Trashed {
            to: second.from.clone(),
            ..second
        };
        assert!(journal.empty(vec![astray.clone()]).done.is_empty() && astray.to.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_damaged_line_takes_nothing_else_with_it() {
        let root = testing::folder("journal-damaged");
        let file = root.join("moved.jsonl");
        let journal = Journal { file: file.clone() };
        let [first, second] = ["a", "b"].map(|name| trashed(&root, name, 1));
        journal.add(&first).unwrap();
        let mut damaged = File::options().append(true).open(&file).unwrap();
        damaged.write_all(b"\xff\n{\"time\":5,\"from").unwrap();
        journal.add(&second).unwrap();
        assert_eq!(journal.all(), [first.clone(), second.clone()]);
        journal.tidy().unwrap();
        assert_eq!(journal.all(), [first, second]);

        // Not being able to read it is no reason to write over it.
        let saved = fs::read(&file).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(journal.tidy().is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&file).unwrap(), saved);
        fs::remove_dir_all(root).unwrap();
    }
}

//! Moves files to the Trash, but only those that were scanned and chosen.
use crate::{
    duplicates,
    engine::Matches,
    index::{DATA, Listing},
    journal::{Journal, Outcome, Trashed},
    kind::Kind,
    mac,
    scan::Change,
    text::unix_now,
};
use std::{
    collections::HashSet,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// Which of `ids` something is, or is inside.
fn within(listing: &Listing, ids: &[u32]) -> impl Fn(u32) -> Option<u32> {
    let ids: HashSet<_> = ids.iter().copied().collect();
    move |mut id| loop {
        if ids.contains(&id) {
            break Some(id);
        }
        let parent = listing[id].parent;
        if parent == id {
            break None;
        }
        id = parent;
    }
}

/// What to move for a selection: everything in it that isn't inside something else in it.
pub fn plan(listing: &Listing, matches: &Matches, ids: &[u32]) -> Result<Vec<u32>, &'static str> {
    let selected = within(listing, ids);
    let mut groups = matches.groups.values();
    if groups.any(|files| files.iter().all(|&id| selected(id).is_some())) {
        return Err(
            "Keep at least one copy of each duplicate. Open a group to select all but the newest.",
        );
    }
    let mut plan = vec![];
    for &id in ids {
        let node = &listing[id];
        if node.parent == id
            || node.kind == Kind::Trash
            || node.incomplete()
            || node.inode == 0
            || (node.dir() && protected(&listing.path(id)))
        {
            return Err(
                "Deselect protected locations, scanned places, the Trash and folders \
                 that couldn’t be read completely.",
            );
        }
        if selected(node.parent).is_none() {
            plan.push(id);
        }
    }
    Ok(plan)
}

/// Moves what was planned, except for the last copy of anything. The one to keep may have changed
/// or gone since the files were compared.
pub fn move_all(listing: &Listing, matches: &Matches, plan: &[u32]) -> Outcome {
    let item = within(listing, plan);
    let groups = matches.groups.values();
    let groups: Vec<_> = groups
        .filter(|files| files.iter().any(|&id| item(id).is_some()))
        .collect();
    let files = groups.iter().copied().flatten();
    let files = files.map(|&id| (listing[id].length(), id)).collect();
    let same = duplicates::same(files, |id| listing.path(id));

    let mut last = HashSet::new();
    let mut folders = HashSet::new();
    for files in groups {
        let kept = files.iter().filter(|&&id| item(id).is_none());
        let kept: HashSet<_> = kept.filter_map(|id| same.get(id)).collect();
        for &id in files {
            let number = same.get(&id);
            if number.is_none() {
                folders.extend(listing.path(id).parent().map(Path::to_owned));
            }
            if !number.is_some_and(|number| kept.contains(number)) {
                last.extend(item(id));
            }
        }
    }
    let mut moved = Outcome::default();
    let time = unix_now();
    for &id in plan {
        let path = listing.path(id);
        let result = if last.contains(&id) {
            Err("Another copy changed. Recheck duplicates.".into())
        } else {
            move_item(&path, listing.device(id), listing[id].inode)
        };
        match result {
            Ok(to) => {
                let both = [path.parent(), to.parent()].into_iter().flatten();
                folders.extend(both.map(Path::to_owned));
                moved.done.push(Trashed {
                    time,
                    from: path,
                    to,
                    inode: listing[id].inode,
                    bytes: listing[id].bytes,
                });
            }
            Err(reason) => moved.failed.push((path, reason)),
        }
    }
    let changes = folders.into_iter().map(|path| Change { path, deep: false });
    moved.changes = changes.collect();
    if let Some(journal) = Journal::open() {
        journal.add(&moved.done).ok();
    }
    moved
}

fn move_item(path: &Path, device: u32, inode: u64) -> Result<PathBuf, String> {
    if protected(path) {
        return Err("This location is protected.".into());
    }
    mac::trash(path, device, inode)
}

fn protected(path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(DATA).or_else(|_| path.strip_prefix("/")) else {
        return true;
    };
    let Some(parent) = relative.parent() else {
        return true;
    };
    parent.as_os_str().is_empty()
        || parent == Path::new("Users")
        || parent == Path::new("Volumes")
        || relative.starts_with("System")
        || relative.iter().any(|part| {
            part == ".."
                || part.as_bytes().eq_ignore_ascii_case(b".Trash")
                || part.as_bytes().eq_ignore_ascii_case(b".Trashes")
        })
        || std::env::home_dir().is_some_and(|home| home.ends_with(relative))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{index::Type, scan::scan, testing};
    use std::{
        fs,
        os::unix::fs::{MetadataExt, symlink},
        sync::Arc,
    };

    #[test]
    fn protects_both_spellings_of_system_locations() {
        for path in [
            "/",
            "/System",
            "/Library",
            "/Applications",
            "/Users",
            "/Users/name",
            "/Volumes/Disk",
            "/Users/name/.Trash/file",
            "/private/tmp/../tmp",
        ] {
            assert!(protected(Path::new(path)));
            assert!(protected(&Path::new(DATA).join(&path[1..])));
        }
        assert!(!protected(
            &Path::new(DATA).join("Users/name/project/target")
        ));
    }

    #[test]
    fn refuses_replacements_and_redirected_parents() {
        let root = testing::folder("guard");
        let file = root.join("original");
        fs::write(&file, b"original").unwrap();
        let info = file.metadata().unwrap();
        let device = info.dev() as u32;
        symlink(&root, root.join("link")).unwrap();
        #[cfg(target_os = "macos")]
        assert!(move_item(&root.join("link/original"), device, info.ino()).is_err());
        assert!(move_item(&file, device ^ 1, info.ino()).is_err());
        fs::rename(&file, root.join("first")).unwrap();
        fs::write(&file, b"replacement").unwrap();
        assert!(move_item(&file, device, info.ino()).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"replacement");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn plans_the_outermost_items_and_keeps_a_copy() {
        let root = testing::folder("plan");
        for path in ["dir/inner", ".Trash"] {
            fs::create_dir_all(root.join(path)).unwrap();
        }
        for path in ["dir/source", "copy", ".Trash/old"] {
            fs::write(root.join(path), b"same").unwrap();
        }
        let index = scan(std::slice::from_ref(&root), None, &Arc::default(), None).unwrap();
        let find = |path: &str| testing::find(&index, &root.join(path));
        let (base, dir, source, copy) = (
            index.roots[0],
            find("dir"),
            find("dir/source"),
            find("copy"),
        );
        let listing = Listing::new(Arc::new(index.clone()));
        let mut matches = Matches::default();
        matches.groups.insert(source, vec![source, copy]);
        assert!(plan(&listing, &matches, &[base]).is_err());
        assert!(plan(&listing, &matches, &[dir, copy]).is_err());
        assert_eq!(plan(&listing, &matches, &[source, dir]).unwrap(), [dir]);
        assert_eq!(plan(&listing, &matches, &[copy]).unwrap(), [copy]);

        // What is in the Trash may be gone tomorrow, so it isn't a copy to keep.
        let mut candidates = index.candidates(1..u64::MAX);
        candidates.sort_unstable();
        let mut expected = [(4, source), (4, copy)];
        expected.sort_unstable();
        assert_eq!(candidates, expected);

        // The copy to keep is different now, so the other one stays, whatever it is part of.
        fs::write(root.join("dir/source"), b"diff").unwrap();
        for item in [copy, dir] {
            let moved = move_all(&listing, &matches, &[item]);
            assert_eq!((moved.done.len(), moved.failed.len()), (0, 1));
            let folders: HashSet<_> = moved.changes.into_iter().map(|c| c.path).collect();
            assert_eq!(folders, [root.clone(), root.join("dir")].into());
        }
        assert!(root.join("copy").exists());

        // Nobody has seen what is in a folder that wasn't read yet.
        let mut partial = index.clone();
        partial.nodes[find("dir/inner") as usize].ty = Type::Pending;
        let listing = Listing::new(Arc::new(partial.finish()));
        assert!(plan(&listing, &Matches::default(), &[dir]).is_err());
        assert!(plan(&listing, &Matches::default(), &[copy]).is_ok());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "Moves files to the real Trash and back"]
    fn trash_round_trip() {
        let root = testing::folder("restore");
        let file = root.join(format!("strata-fixture-{}.txt", std::process::id()));
        fs::write(&file, b"round trip").unwrap();
        let alias = Path::new(DATA).join(file.strip_prefix("/").unwrap());
        for path in [&alias, &root] {
            let info = path.metadata().unwrap();
            let moved = move_item(path, info.dev() as u32, info.ino()).unwrap();
            assert!(!path.exists());
            assert_eq!(moved.metadata().unwrap().ino(), info.ino());
            fs::rename(&moved, path).unwrap();
            assert_eq!(fs::read(&file).unwrap(), b"round trip");
        }
        fs::remove_dir_all(root).unwrap();
    }
}

//! Moves files to the Trash, but only those that were scanned and chosen.
use crate::{
    duplicates,
    engine::Matches,
    index::{DATA, Listing},
    kind::Kind,
    mac,
    scan::Change,
};
use std::{
    collections::HashSet,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// What happened to a selection.
#[derive(Default)]
pub struct Moved {
    pub count: usize,
    /// The folders that are different now.
    pub changes: Vec<Change>,
    pub failed: Vec<(PathBuf, String)>,
}

/// What to move for a selection: everything in it that isn't inside something else in it.
pub fn plan(listing: &Listing, matches: &Matches, ids: &[u32]) -> Result<Vec<u32>, &'static str> {
    let selected: HashSet<_> = ids.iter().copied().collect();
    let covered = |mut id: u32| loop {
        if selected.contains(&id) {
            break true;
        }
        let parent = listing[id].parent;
        if parent == id {
            break false;
        }
        id = parent;
    };
    if matches
        .groups
        .values()
        .any(|files| files.iter().all(|&id| covered(id)))
    {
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
        if !covered(node.parent) {
            plan.push(id);
        }
    }
    Ok(plan)
}

/// Moves what was planned. When it comes from a group of duplicates, all of them have to match
/// still, because the one to keep may have changed since.
pub fn move_all(listing: &Listing, plan: &[u32], group: Option<&[u32]>) -> Moved {
    let mut moved = Moved::default();
    if let Some(group) = group {
        let files: Vec<_> = group.iter().map(|&id| (id, listing.path(id))).collect();
        if !duplicates::still_match(listing[group[0]].length(), &files) {
            let reason = "The copies aren’t the same any more. Check for duplicates again.";
            let failed = plan.iter().map(|&id| (listing.path(id), reason.into()));
            moved.failed = failed.collect();
            return moved;
        }
    }
    let mut folders = HashSet::new();
    for &id in plan {
        let path = listing.path(id);
        match move_item(&path, listing.device(id), listing[id].inode) {
            Ok(now) => {
                moved.count += 1;
                folders.extend(
                    [path.parent(), now.parent()]
                        .into_iter()
                        .flatten()
                        .map(Path::to_owned),
                );
            }
            Err(reason) => moved.failed.push((path, reason)),
        }
    }
    let changes = folders.into_iter().map(|path| Change { path, deep: false });
    moved.changes = changes.collect();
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
    use crate::{scan::scan, testing};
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
        fs::create_dir(root.join("dir")).unwrap();
        for path in ["dir/source", "copy"] {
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

        // The copy to keep is different now, so the other one stays where it is.
        fs::write(root.join("dir/source"), b"diff").unwrap();
        let moved = move_all(&listing, &[copy], Some(&[source, copy]));
        assert_eq!((moved.count, moved.failed.len()), (0, 1));
        assert!(root.join("copy").exists());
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

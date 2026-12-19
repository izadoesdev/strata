use crate::scan::DATA;
use std::{
    ffi::{CStr, CString, OsStr},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

pub fn protected(path: &Path) -> bool {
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

pub fn move_item(path: &Path, dev: u32, inode: u64) -> Result<(), String> {
    move_checked(path, dev, inode).map(drop)
}

fn move_checked(path: &Path, dev: u32, inode: u64) -> Result<PathBuf, String> {
    unsafe extern "C" {
        fn strata_trash(
            path: *const libc::c_char,
            dev: u32,
            inode: u64,
            output: *mut libc::c_char,
            capacity: usize,
        ) -> bool;
    }
    if protected(path) {
        return Err("This location is protected.".into());
    }
    let path =
        CString::new(path.to_str().ok_or("Invalid path encoding")?).map_err(|_| "Invalid path")?;
    let mut output = [0; libc::PATH_MAX as usize];
    // The bridge copies the destination or localized error before draining its autorelease pool.
    let moved =
        unsafe { strata_trash(path.as_ptr(), dev, inode, output.as_mut_ptr(), output.len()) };
    let result = unsafe { CStr::from_ptr(output.as_ptr()) };
    if moved {
        Ok(OsStr::from_bytes(result.to_bytes()).into())
    } else {
        Err(result.to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs, io,
        os::unix::fs::{MetadataExt, symlink},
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
        assert!(!protected(Path::new(
            "/System/Volumes/Data/Users/name/project/target"
        )));
    }

    #[test]
    fn refuses_replacements_and_redirected_parents() -> io::Result<()> {
        let root = std::env::temp_dir()
            .canonicalize()?
            .join(format!("strata-guard-{}", std::process::id()));
        fs::create_dir(&root)?;
        let file = root.join("original");
        fs::write(&file, b"original")?;
        let m = file.metadata()?;
        let dev = m.dev() as u32;
        symlink(&root, root.join("link"))?;
        assert!(move_item(&root.join("link/original"), dev, m.ino()).is_err());
        assert!(move_item(&file, dev ^ 1, m.ino()).is_err());
        fs::rename(&file, root.join("first"))?;
        fs::write(&file, b"replacement")?;
        assert!(move_item(&file, dev, m.ino()).is_err());
        assert_eq!(fs::read(&file)?, b"replacement");
        fs::remove_dir_all(root)
    }

    #[test]
    #[ignore = "Moves a test fixture to the actual Mac Trash and restores it"]
    fn trash_round_trip() -> io::Result<()> {
        let root = std::env::temp_dir()
            .canonicalize()?
            .join(format!("strata-restore-{}", std::process::id()));
        fs::create_dir(&root)?;
        let file = root.join(format!("strata-fixture-{}.txt", std::process::id()));
        fs::write(&file, b"round trip")?;
        let alias = Path::new(DATA).join(file.strip_prefix("/").unwrap());
        for path in [&alias, &root] {
            let m = path.metadata()?;
            let moved = move_checked(path, m.dev() as u32, m.ino()).map_err(io::Error::other)?;
            assert!(!path.exists());
            assert_eq!(moved.metadata()?.ino(), m.ino());
            fs::rename(&moved, path)?;
            assert_eq!(fs::read(&file)?, b"round trip");
        }
        fs::remove_dir_all(root)
    }
}

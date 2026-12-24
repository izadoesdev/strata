//! Helpers for tests that work on real files.
use crate::index::Index;
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

/// A new, empty folder. Tests remove it when they pass.
pub fn folder(name: &str) -> PathBuf {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let path = temp.join(format!("strata-{name}-{}", std::process::id()));
    fs::remove_dir_all(&path).ok();
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    path
}

/// The id of whatever is at this path.
pub fn find(index: &Index, path: &Path) -> u32 {
    let found = index.locate(path.parent().unwrap()).unwrap();
    assert!(
        found.1,
        "{} is not in the index",
        path.parent().unwrap().display()
    );
    let name = path.file_name().unwrap();
    let mut children = index[found.0].children();
    children.find(|&id| index.name(id) == name).unwrap()
}

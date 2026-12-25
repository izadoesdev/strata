//! Looks closely at one thing: what it is, what needs it, and what would happen without it.
use super::{How, look, print};
use crate::{
    advice::Judge,
    busy::Busy,
    git,
    index::Listing,
    known::What,
    report::{self, Why},
    trash::Chosen,
    weigh::weigh,
};
use std::{
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicU64,
};

pub fn why(path: &Path, how: &How) -> io::Result<()> {
    let (mut found, chosen) = examine(path, how, |listing| Judge::new(listing, None))?;
    let seen = AtomicU64::default();
    let paths = [chosen.path];
    let weights = print::waiting("Weighing", &seen, || weigh(&paths, &seen, &|| false));
    found.frees = weights.map(|weights| weights.back(|_| true));
    super::show(how, &found, print::why)
}

type Judging = fn(&Listing) -> Judge<'_>;

/// Finds out everything about something but what comes back.
pub fn examine(path: &Path, how: &How, judge: Judging) -> io::Result<(Why, Chosen)> {
    let path = own(path)?;
    let info = path.symlink_metadata()?;
    let why = if info.is_dir() {
        folder(&path, how, judge)?
    } else {
        report::why_file(&path, &info, &Busy::now())
    };
    let chosen = Chosen {
        path,
        device: info.dev() as u32,
        inode: info.ino(),
        frees: 0,
    };
    Ok((why, chosen))
}

/// The path without links to other folders. If it is a link itself, that is what it is about.
fn own(path: &Path) -> io::Result<PathBuf> {
    // With a slash after it, which shells add, the system would follow the link.
    let path = &path.components().collect::<PathBuf>();
    let named =
        |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if path.is_symlink() => {
            let parent = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            Ok(parent.canonicalize().map_err(named)?.join(name))
        }
        _ => path.canonicalize().map_err(named),
    }
}

fn folder(path: &Path, how: &How, judge: Judging) -> io::Result<Why> {
    // What is around it can say what it is, and who needs it.
    let around = match (git::checkout(path), What::around(path)) {
        (Some(checkout), _) => checkout,
        (None, Some((whole, what))) if what.known().is_some_and(|known| known.project) => {
            whole.parent().unwrap_or(whole)
        }
        (None, Some((whole, _))) => whole,
        (None, None) => path,
    };
    let listing = look(&[around.to_owned()], how, None)?;
    let find = |listing: &Listing| {
        let found = listing.locate(path).filter(|&(_, exact)| exact);
        found.map(|(id, _)| id)
    };
    if let Some(id) = find(&listing) {
        return Ok(report::why(&judge(&listing), id));
    }
    let listing = look(&[path.to_owned()], how, None)?;
    Ok(report::why(&judge(&listing), listing.roots[0]))
}

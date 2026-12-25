//! Looks closely at one thing: what it is, what needs it, and what would happen without it.
use super::{How, judged, look, print};
use crate::{
    advice::{Advice, Judge, Verdict},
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
    let path = own(path)?;
    let info = path.symlink_metadata()?;
    let seen = AtomicU64::default();
    let weigh = |paths: &[PathBuf]| {
        let weights = print::waiting("Weighing", &seen, || weigh(paths, &seen, &|| false));
        weights.unwrap_or_default()
    };
    let found = if info.is_dir() {
        let (listing, id) = folder(&path, how)?;
        let judge = Judge::new(&listing, None);
        let mut found = report::why(&judge, id);
        // The folder itself is the first one.
        let mut all = vec![found.advice.clone()];
        if found.part_of.is_none() && found.advice.verdict != Verdict::Safe {
            all.extend(parts(&judge, &path));
        }
        let mut paths = vec![path];
        paths.extend(all.iter().skip(1).map(|one| listing.path(one.id)));
        let weights = weigh(&paths);
        found.frees = weights.together([0]);
        found.groups = report::groups(&listing, &all, &weights, |i| i > 0);
        found
    } else {
        let mut found = report::why_file(&path, &info, &Busy::now());
        found.frees = weigh(&[path]).together([0]);
        found
    };
    super::show(how, &found, print::why)
}

/// What could go from a folder while the rest of it stays.
fn parts(judge: &Judge, folder: &Path) -> Vec<Advice> {
    let mut all = judged(judge);
    all.retain(|one| {
        let path = judge.index.path(one.id);
        let goes = one.verdict <= Verdict::Check && one.tool.is_none();
        goes && path != folder && path.starts_with(folder)
    });
    all
}

/// Finds out everything that matters before something goes, but not what comes back.
pub fn examine(path: &Path, how: &How) -> io::Result<(Why, Chosen)> {
    let path = own(path)?;
    let info = path.symlink_metadata()?;
    let why = if info.is_dir() {
        let (listing, id) = folder(&path, how)?;
        report::why(&Judge::again(&listing, None), id)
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

/// Reads a folder, and as much around it as it takes to understand it.
fn folder(path: &Path, how: &How) -> io::Result<(Listing, u32)> {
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
        return Ok((listing, id));
    }
    let listing = look(&[path.to_owned()], how, None)?;
    let id = listing.roots[0];
    Ok((listing, id))
}

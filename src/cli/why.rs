//! Looks closely at one thing: what it is, what needs it, and what would happen without it.
use super::{How, look};
use crate::{
    advice::{Advice, Judge, Verdict, installed, installer},
    cli::{
        print,
        report::{Item, Part, Why, contents},
    },
    git, kind,
    known::What,
    text::visible,
    trash::Chosen,
    weigh::weigh,
};
use std::{
    fs::Metadata,
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicU64,
};

/// How much of what is inside something says enough about it.
const INSIDE: usize = 5;

pub fn why(path: &Path, how: &How) -> io::Result<()> {
    let (mut found, chosen) = examine(path, how)?;
    let seen = AtomicU64::default();
    let paths = [chosen.path];
    let weights = print::waiting("Weighing", &seen, || weigh(&paths, &seen, &|| false));
    found.frees = weights.map(|weights| weights.back(|_| true));
    super::show(how, &found, print::why)
}

/// Finds out everything about something but what comes back.
pub fn examine(path: &Path, how: &How) -> io::Result<(Why, Chosen)> {
    let path = own(path)?;
    let info = path.symlink_metadata()?;
    let checkout = path.ancestors().skip(usize::from(info.is_file()));
    let checkout = checkout.clone().find(|folder| folder.join(".git").exists());
    let chosen = Chosen {
        path: path.clone(),
        device: info.dev() as u32,
        inode: info.ino(),
        frees: 0,
    };
    let why = if info.is_dir() {
        folder(&path, checkout, how)?
    } else {
        file(&path, &info, checkout)
    };
    Ok((why, chosen))
}

/// The path without links to other folders. If it is a link itself, that is what it is about.
fn own(path: &Path) -> io::Result<PathBuf> {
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

/// The outermost thing that Strata knows with this in it, going by names.
fn whole(path: &Path) -> Option<(&Path, What)> {
    let known = path.ancestors().map(|folder| (folder, What::of(folder)));
    known
        .filter(|(_, what)| what.known().is_some() && !what.each())
        .last()
}

fn folder(path: &Path, checkout: Option<&Path>, how: &How) -> io::Result<Why> {
    // What is around it can say what it is, and who needs it.
    let around = match (checkout, whole(path)) {
        (Some(checkout), _) => checkout,
        (None, Some((whole, what))) if what.known().is_some_and(|known| known.project) => {
            whole.parent().unwrap_or(whole)
        }
        (None, Some((whole, _))) => whole,
        (None, None) => path,
    };
    let mut listing = look(&[around.to_owned()], how, None)?;
    let find = |listing: &crate::index::Listing| {
        let found = listing.locate(path).filter(|&(_, exact)| exact);
        found.map(|(id, _)| id)
    };
    let id = match find(&listing) {
        Some(id) => id,
        None => {
            listing = look(&[path.to_owned()], how, None)?;
            listing.roots[0]
        }
    };
    let judge = Judge::new(&listing, None);
    let whole = judge.whole(id);
    let mut largest = contents(&listing, id, |id| listing[id].bytes > 0);
    largest.truncate(INSIDE);
    Ok(Why {
        item: Item::new(&listing, id),
        advice: judge.one(whole.unwrap_or(id)),
        frees: None,
        part_of: whole.map(|whole| Part {
            path: visible(&listing.path(whole)),
            what: listing[whole].what.name(),
        }),
        project: checkout.filter(|&checkout| checkout != path).map(visible),
        used_by: judge.used_by(id).map(Into::into),
        source: None,
        largest: largest
            .into_iter()
            .map(|id| Item::new(&listing, id))
            .collect(),
    })
}

fn file(path: &Path, info: &Metadata, checkout: Option<&Path>) -> Why {
    let created = info.created().ok();
    let created = created.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    let created = created.map_or(0, |time| time.as_secs() as u32);
    let whole = whole(path.parent().unwrap_or(path));
    let tracked = |checkout: &Path| {
        let tracked = git::tracked(checkout, &[path.to_owned()]);
        tracked.is_some_and(|tracked| !tracked.is_empty())
    };
    let why = if whole.is_some() {
        "It is part of something larger, so look at all of that."
    } else if checkout.is_some_and(tracked) {
        "Git keeps it."
    } else {
        "Only you know whether you still need it."
    };
    let advice = if installer(path) {
        installed(0, created)
    } else {
        Advice::new(0, Verdict::Unknown, why)
    };
    Why {
        item: Item {
            path: visible(path),
            folder: false,
            kind: kind::file(path.file_name().unwrap_or_default()),
            what: installer(path).then_some("Installer"),
            bytes: info.blocks() * 512,
            files: 1,
            changed: info.mtime().try_into().unwrap_or(0),
            created,
            incomplete: false,
        },
        advice,
        frees: None,
        part_of: whole.map(|(whole, what)| Part {
            path: visible(whole),
            what: what.name(),
        }),
        project: checkout.map(visible),
        used_by: None,
        source: crate::mac::source(path),
        largest: vec![],
    }
}

//! What someone marked in any folder. A mark is for one file or folder on the disk, and never for
//! another one that took its place.
use super::super::pick::Choice;
use crate::{
    advice::Judge,
    engine::Matches,
    index::{Index, Listing},
    journal::Outcome,
    known::Back,
    report::{self, Item},
    text::place,
    trash::{self, Chosen},
    weigh::{Weights, weigh},
};
use rayon::prelude::*;
use std::{
    cmp::Reverse,
    collections::BTreeMap,
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

#[derive(Clone)]
struct Mark {
    /// The folder itself, or the one that a file is in.
    folder: u32,
    directory: bool,
    inode: u64,
    device: u32,
}

#[derive(Default, Clone)]
pub(super) struct Marks(BTreeMap<PathBuf, Mark>);

/// The command that cleans something, or what it is a part of, better than the Trash.
pub(super) fn managed(listing: &Listing, mut id: u32) -> Option<&'static str> {
    loop {
        let known = listing[id].what.known();
        if let Some(Back::Tool(command)) = known.map(|known| known.back) {
            return Some(command);
        }
        let parent = listing[id].parent;
        if parent == id {
            return None;
        }
        id = parent;
    }
}

impl Marks {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn remove(&mut self, path: &Path) {
        self.0.remove(path);
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.0.contains_key(path)
    }

    pub fn inside(&self, path: &Path) -> bool {
        path.ancestors().skip(1).any(|parent| self.contains(parent))
    }

    pub fn follow(&mut self, follow: impl Fn(u32) -> Option<u32>) {
        self.0.retain(|_, mark| {
            let Some(id) = follow(mark.folder) else {
                return false;
            };
            mark.folder = id;
            true
        });
    }

    pub fn toggle(&mut self, listing: &Listing, ids: &[u32]) -> Result<(), String> {
        let mut reason = None;
        let mut available = vec![];
        let mut nested = false;
        let matches = Matches::default();
        for &id in ids {
            let path = listing.path(id);
            if self.inside(&path) {
                reason = Some("Already in a selected folder.".into());
                continue;
            }
            if let Some(command) = managed(listing, id) {
                reason = Some(format!("Clean with  {command}"));
            } else if let Err(why) = trash::plan(listing, &matches, &[id]) {
                reason = Some(why.into());
            } else {
                nested |= listing[id].dir() && !self.is_empty();
                available.push((path, id));
            }
        }
        let select = available.iter().any(|(path, _)| !self.contains(path));
        for (path, id) in available {
            if select {
                self.0.insert(
                    path,
                    Mark {
                        directory: listing[id].dir(),
                        folder: if listing[id].dir() {
                            id
                        } else {
                            listing[id].parent
                        },
                        inode: listing[id].inode,
                        device: listing.device(id),
                    },
                );
            } else {
                self.remove(&path);
            }
        }
        if select && nested {
            let inside: Vec<_> = self
                .0
                .keys()
                .filter(|path| self.inside(path))
                .cloned()
                .collect();
            for path in inside {
                self.remove(&path);
            }
        }
        reason.map_or(Ok(()), Err)
    }
}

pub(super) struct Plan {
    pub choice: Choice,
    pub weights: Weights,
    pub back: u64,
    chosen: Vec<Chosen>,
}

impl Plan {
    pub fn new(index: &Arc<Index>, marks: Marks, cancel: &AtomicBool) -> io::Result<Self> {
        let stopped = || cancel.load(Relaxed);
        let listing = Listing::new(index.clone());
        let judge = Judge::new(&listing, None);
        let entry = |(path, mark): (PathBuf, Mark)| -> io::Result<_> {
            if stopped() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let info = path.symlink_metadata().ok();
            let info =
                info.filter(|info| (info.dev() as u32, info.ino()) == (mark.device, mark.inode));
            let Some(info) = info else {
                let message = format!("{} changed. Pick it again.", place(&path));
                return Err(io::Error::other(message));
            };
            let (item, advice) = if mark.directory {
                let advice = judge.each(&[mark.folder]).remove(0);
                (Item::new(&listing, mark.folder), advice)
            } else {
                let found = report::why_file(&path, &info, &judge.busy);
                (found.item, found.advice)
            };
            let chosen = Chosen {
                path,
                device: mark.device,
                inode: mark.inode,
                frees: 0,
            };
            Ok((advice, item, chosen))
        };
        // There can be thousands of files, and Git gets a question about each.
        let entries = marks.0.into_par_iter().map(entry);
        let mut entries: Vec<_> = entries.collect::<io::Result<_>>()?;
        // What speaks against going comes first.
        entries.sort_by_key(|(advice, item, _)| Reverse((advice.verdict, item.bytes)));
        let paths: Vec<_> = entries
            .iter()
            .map(|(_, _, chosen)| chosen.path.clone())
            .collect();
        let weights =
            weigh(&paths, &AtomicU64::default(), &stopped).ok_or(io::ErrorKind::Interrupted)?;
        let mut advice = vec![];
        let mut items = vec![];
        let mut chosen = vec![];
        for (i, entry) in entries.into_iter().enumerate() {
            advice.push(entry.0);
            items.push(entry.1);
            chosen.push(Chosen {
                frees: weights.alone(i).unwrap_or(0),
                ..entry.2
            });
        }
        Ok(Self {
            choice: Choice::review(advice, items),
            back: weights.back(|_| true),
            weights,
            chosen,
        })
    }

    /// Moves everything but what has more against it than when someone agreed.
    pub fn send(self, index: &Arc<Index>) -> Outcome {
        let listing = Listing::new(index.clone());
        let all = self.choice.advice.iter().zip(&self.choice.items);
        let folders = all.filter(|(_, item)| item.folder);
        let folders: Vec<_> = folders.map(|(advice, _)| advice).collect();
        let doubts = Judge::new(&listing, None).doubts(&folders).into_iter();
        let doubts: Vec<_> = doubts.map(|(id, why)| (index.path(id), why)).collect();
        let mut stays = vec![];
        let mut goes = self.chosen;
        goes.retain(|chosen| {
            let doubt = doubts
                .iter()
                .find(|(path, _)| chosen.path.starts_with(path));
            stays.extend(doubt.map(|(_, why)| (chosen.path.clone(), why.clone())));
            doubt.is_none()
        });
        let mut outcome = trash::send(goes);
        outcome.failed.extend(stays);
        outcome
    }
}

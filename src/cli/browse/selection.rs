//! A mark outlives the open folder. Always move the original device and
//! inode, even if another file has taken its place since the review.
use super::super::{How, pick::Choice, why::examine};
use crate::{
    advice::{Advice, Judge, Verdict},
    engine::Matches,
    index::{Index, Listing},
    journal::Outcome,
    known::Back,
    report::{self, Item},
    text::place,
    trash::{self, Chosen},
    weigh::{Weights, weigh},
};
use std::{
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
    folder: u32,
    directory: bool,
    frees: u64,
    inode: u64,
    device: u32,
}

#[derive(Default, Clone)]
pub(super) struct Marks(BTreeMap<PathBuf, Mark>);

fn tool(index: &Index, id: u32) -> Option<&'static str> {
    match index[id].what.known()?.back {
        Back::Tool(command) => Some(command),
        _ => None,
    }
}

pub(super) fn managed(listing: &Listing, id: u32) -> Option<&'static str> {
    let mut folder = if listing[id].dir() {
        id
    } else {
        listing[id].parent
    };
    loop {
        if let Some(command) = tool(listing, folder) {
            return Some(command);
        }
        let parent = listing[folder].parent;
        if parent == folder {
            return None;
        }
        folder = parent;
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
                        frees: listing[id].bytes.saturating_sub(listing[id].copied()),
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
    checks: Vec<Advice>,
}

/// A parent must not hide a tool, an only copy or an uncommitted checkout.
fn check_folder(
    listing: &Listing,
    id: u32,
    judge: &Judge,
    checks: &mut Vec<Advice>,
) -> io::Result<(Item, Advice)> {
    let mut advice = judge.one(judge.whole(id).unwrap_or(id));
    checks.push(advice.clone());
    let mut pending = vec![id];
    while let Some(child) = pending.pop() {
        let node = &listing[child];
        if let Some(command) = tool(listing, child) {
            let path = place(&listing.path(child));
            return Err(io::Error::other(format!(
                "{path} stays. Clean with  {command}"
            )));
        }
        let known = node.what.known();
        if child != advice.id
            && (node.what.checkout() || known.is_some_and(|k| k.back == Back::Never))
        {
            let inner = judge.one(child);
            if inner.verdict == Verdict::OnlyCopy
                || (inner.verdict == Verdict::Check && advice.verdict != Verdict::OnlyCopy)
            {
                advice = inner.clone();
                advice.why = format!("{}  {}", place(&listing.path(child)), inner.why);
            }
            checks.push(inner);
        }
        pending.extend(node.children().filter(|&id| listing[id].dir()));
    }
    Ok((Item::new(listing, id), advice))
}

impl Plan {
    pub fn new(index: &Arc<Index>, marks: Marks, cancel: &AtomicBool) -> io::Result<Self> {
        let listing = Listing::new(index.clone());
        let judge = Judge::new(index, None);
        let mut entries = Vec::new();
        let mut checks = vec![];
        let stopped = || cancel.load(Relaxed);
        for (path, mark) in marks.0 {
            if stopped() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let info = path.symlink_metadata()?;
            if info.dev() as u32 != mark.device || info.ino() != mark.inode {
                return Err(io::Error::other(format!(
                    "{} changed. Pick again.",
                    place(&path)
                )));
            }
            let (item, advice) = if mark.directory {
                check_folder(&listing, mark.folder, &judge, &mut checks)?
            } else {
                let mut found = report::why_file(&path, &info);
                let whole = judge.whole(mark.folder).unwrap_or(mark.folder);
                if index[whole]
                    .what
                    .known()
                    .is_some_and(|k| k.back == Back::Never)
                {
                    found.advice = judge.one(whole);
                    checks.push(found.advice.clone());
                }
                (found.item, found.advice)
            };
            if let Some(tool) = advice.tool {
                return Err(io::Error::other(format!("Clean with  {tool}")));
            }
            let chosen = Chosen {
                path,
                device: mark.device,
                inode: mark.inode,
                frees: mark.frees,
            };
            entries.push((advice, item, chosen));
        }
        entries.sort_by_key(|(a, item, _)| {
            let priority = match a.verdict {
                Verdict::OnlyCopy => 0,
                Verdict::Check => 1,
                Verdict::Unknown => 2,
                Verdict::Safe => 3,
            };
            (priority, std::cmp::Reverse(item.bytes))
        });
        let paths: Vec<_> = entries
            .iter()
            .map(|(_, _, chosen)| chosen.path.clone())
            .collect();
        let weights =
            weigh(&paths, &AtomicU64::default(), &stopped).ok_or(io::ErrorKind::Interrupted)?;
        let back = weights.back(|_| true);
        let mut advice = vec![];
        let mut items = vec![];
        let mut chosen = vec![];
        for (entry, item, mut mark) in entries {
            if paths.len() == 1 {
                mark.frees = back;
            }
            advice.push(entry);
            items.push(item);
            chosen.push(mark);
        }
        Ok(Self {
            choice: Choice::review(advice, items),
            weights,
            back,
            chosen,
            checks,
        })
    }

    pub fn send(self, index: &Index) -> Outcome {
        let checks = self.checks.iter().collect::<Vec<_>>();
        let doubts = Judge::new(index, None).doubts(&checks);
        if !doubts.is_empty() {
            return Outcome {
                failed: doubts
                    .into_iter()
                    .map(|(id, reason)| (index.path(id), reason))
                    .collect(),
                ..Default::default()
            };
        }
        let mut failed = vec![];
        let how = How {
            json: true,
            fresh: false,
        };
        for (chosen, advice) in self.chosen.iter().zip(self.choice.advice) {
            if chosen.path.is_dir() {
                continue;
            }
            match examine(&chosen.path, &how) {
                Ok((now, _))
                    if (now.advice.verdict != advice.verdict
                        && advice.verdict != Verdict::OnlyCopy)
                        || now.advice.tool.is_some() =>
                {
                    failed.push((chosen.path.clone(), now.advice.why));
                }
                Err(error) => failed.push((chosen.path.clone(), error.to_string())),
                _ => {}
            }
        }
        if !failed.is_empty() {
            return Outcome {
                failed,
                ..Default::default()
            };
        }
        trash::send(self.chosen)
    }
}

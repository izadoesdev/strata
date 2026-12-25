//! What every command answers. People and programs get the same facts.
use crate::{
    advice::{Advice, Verdict},
    index::{Index, Listing, Type},
    kind::{KINDS, Kind},
    text::visible,
    weigh::Weights,
};
use serde::{Serialize, Serializer};
use std::path::{Path, PathBuf};

/// Something on the disk.
#[derive(Clone, Debug, Serialize)]
pub struct Item {
    #[serde(serialize_with = "path")]
    pub path: PathBuf,
    pub folder: bool,
    pub kind: Kind,
    /// What it is, if Strata recognises it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub what: Option<&'static str>,
    pub bytes: u64,
    pub files: u64,
    #[serde(serialize_with = "time")]
    pub changed: u32,
    #[serde(serialize_with = "time")]
    pub created: u32,
    /// Some of it couldn't be read, so it takes more than this says.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

impl Item {
    pub fn new(listing: &Listing, id: u32) -> Self {
        let node = &listing[id];
        let project = listing.projects.get(&id);
        let checkout = project.map(|project| match project.worktree {
            true => "Git worktree",
            false => "Git repository",
        });
        Self {
            path: visible(&listing.path(id)),
            folder: node.dir(),
            kind: node.kind,
            what: checkout.or(node.what.known().map(|known| known.name)),
            bytes: node.bytes,
            files: node.files(),
            // Someone works on a project, and tools on what is in it.
            changed: project.map_or(node.changed, |project| project.changed),
            created: node.created,
            incomplete: node.incomplete(),
        }
    }
}

/// What the answer goes by.
#[derive(Debug, Serialize)]
pub struct Scan {
    #[serde(serialize_with = "paths")]
    pub places: Vec<PathBuf>,
    pub bytes: u64,
    pub files: u64,
    /// Everything could be read.
    pub complete: bool,
    /// What couldn't be, and why.
    pub skipped: Vec<Skipped>,
}

#[derive(Debug, Serialize)]
pub struct Skipped {
    #[serde(serialize_with = "path")]
    pub path: PathBuf,
    pub reason: String,
}

impl Scan {
    pub fn new(index: &Index) -> Self {
        let skipped = index.errors.iter().map(|(path, reason)| Skipped {
            path: visible(path),
            reason: reason.clone(),
        });
        let mut places: Vec<_> = index
            .roots
            .iter()
            .map(|&id| visible(&index.path(id)))
            .collect();
        places.sort_unstable();
        places.dedup();
        Self {
            places,
            bytes: index.total(),
            files: index.files,
            complete: index.errors.is_empty() && !index.stopped,
            skipped: skipped.collect(),
        }
    }
}

/// What a list leaves out.
#[derive(Debug, Default, Serialize)]
pub struct Rest {
    pub count: usize,
    pub bytes: u64,
}

/// The first few of a list, and what the rest adds up to.
fn first(listing: &Listing, ids: Vec<u32>, limit: usize) -> (Vec<Item>, Rest) {
    let limit = limit.min(ids.len());
    let (shown, rest) = ids.split_at(limit);
    let items = shown.iter().map(|&id| Item::new(listing, id)).collect();
    let rest = Rest {
        count: rest.len(),
        bytes: rest.iter().map(|&id| listing[id].bytes).sum(),
    };
    (items, rest)
}

/// Total and free space on the drive that everything is on.
#[derive(Debug, Serialize)]
pub struct Disk {
    pub capacity: u64,
    pub free: u64,
}

/// `strata`: where the space is.
#[derive(Debug, Serialize)]
pub struct Overview {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk: Option<Disk>,
    pub kinds: Vec<Usage>,
    pub largest: Vec<Item>,
    pub clean: Chances,
    pub scan: Scan,
}

#[derive(Debug, Serialize)]
pub struct Usage {
    pub kind: Kind,
    pub bytes: u64,
}

/// What `strata clean` would offer.
#[derive(Debug, Default, Serialize)]
pub struct Chances {
    pub safe: Rest,
    /// What comes back when all of that goes, if that was quick to find out.
    pub frees: Option<u64>,
    pub check: Rest,
    pub only_copy: Rest,
}

pub fn kinds(index: &Index) -> Vec<Usage> {
    let mut kinds: Vec<_> = KINDS
        .into_iter()
        .map(|kind| Usage {
            kind,
            bytes: index.totals[kind as usize],
        })
        .filter(|usage| usage.bytes > 0)
        .collect();
    kinds.sort_by_key(|usage| std::cmp::Reverse(usage.bytes));
    kinds
}

pub fn overview(
    listing: &Listing,
    advice: &[Advice],
    frees: Option<u64>,
    limit: usize,
) -> Overview {
    let count = |verdict: Verdict| {
        let some = advice.iter().filter(|advice| advice.verdict == verdict);
        let sizes = some.map(|advice| listing[advice.id].bytes);
        let (count, bytes) = sizes.fold((0, 0), |(count, sum), bytes| (count + 1, sum + bytes));
        Rest { count, bytes }
    };
    Overview {
        disk: listing
            .capacity
            .map(|(capacity, free)| Disk { capacity, free }),
        kinds: kinds(listing),
        largest: first(listing, listing.highlights.clone(), limit).0,
        clean: Chances {
            safe: count(Verdict::Safe),
            frees,
            check: count(Verdict::Check),
            only_copy: count(Verdict::OnlyCopy),
        },
        scan: Scan::new(listing),
    }
}

/// `strata ls`: what is in a folder. `strata find`: what fits anywhere.
#[derive(Debug, Serialize)]
pub struct List {
    pub items: Vec<Item>,
    pub more: Rest,
    pub scan: Scan,
}

pub fn list(listing: &Listing, ids: Vec<u32>, limit: usize) -> List {
    let (items, more) = first(listing, ids, limit);
    List {
        items,
        more,
        scan: Scan::new(listing),
    }
}

/// Everything in the folder that was scanned, the largest first.
pub fn contents(listing: &Listing, fits: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut ids = listing.contents(listing.roots[0]);
    ids.retain(|&id| listing[id].ty != Type::Small && fits(id));
    ids.sort_unstable_by_key(|&id| listing[id].rank());
    ids
}

/// The largest things anywhere, none of which is inside another. With a name, folders and files
/// that are called that.
pub fn find(index: &Index, name: Option<&str>, fits: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut found: Vec<u32> = match name {
        None => index.by_kind.iter().flatten().copied().collect(),
        Some(name) => {
            let matches = matcher(name);
            let mut found = vec![];
            let mut pending = index.roots.clone();
            while let Some(id) = pending.pop() {
                for child in index[id].children() {
                    let node = &index[child];
                    if node.ty != Type::Small && matches(&index.name(child).to_string_lossy()) {
                        found.push(child);
                    } else if node.dir() {
                        pending.push(child);
                    }
                }
            }
            found
        }
    };
    found.retain(|&id| index[id].bytes > 0 && fits(id));
    found.sort_unstable_by_key(|&id| index[id].rank());
    found
}

/// Whether a name has these words in it, or fits them as a whole when there is a `*`.
fn matcher(pattern: &str) -> impl Fn(&str) -> bool {
    let pattern = pattern.to_lowercase();
    move |name| {
        let name = name.to_lowercase();
        let Some((start, rest)) = pattern.split_once('*') else {
            return name.contains(&pattern);
        };
        let Some(mut name) = name.strip_prefix(start) else {
            return false;
        };
        let mut parts: Vec<_> = rest.split('*').collect();
        let end = parts.pop().unwrap_or_default();
        for part in parts {
            let Some(at) = name.find(part) else {
                return false;
            };
            name = &name[at + part.len()..];
        }
        name.ends_with(end)
    }
}

/// `strata projects`.
#[derive(Debug, Serialize)]
pub struct Projects {
    pub items: Vec<Project>,
    pub more: Rest,
    pub scan: Scan,
}

#[derive(Debug, Serialize)]
pub struct Project {
    #[serde(flatten)]
    pub item: Item,
    pub worktree: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// What tools made in it.
    pub made_bytes: u64,
}

pub fn projects(
    listing: &Listing,
    limit: usize,
    branch: impl Fn(&Path) -> Option<String>,
    fits: impl Fn(u32) -> bool,
) -> Projects {
    let mut ids: Vec<_> = listing.projects.keys().copied().collect();
    ids.retain(|&id| fits(id));
    ids.sort_unstable_by_key(|&id| listing[id].rank());
    let (items, more) = first(listing, ids.clone(), limit);
    let items = items.into_iter().zip(ids).map(|(item, id)| Project {
        worktree: listing.projects[&id].worktree,
        made_bytes: listing.projects[&id].generated_bytes,
        branch: branch(&item.path),
        item,
    });
    Projects {
        items: items.collect(),
        more,
        scan: Scan::new(listing),
    }
}

/// `strata clean`: everything that could go.
#[derive(Debug, Serialize)]
pub struct Clean {
    /// What comes back when everything safe goes.
    pub frees: u64,
    pub items: Vec<Suggestion>,
    pub scan: Scan,
}

#[derive(Clone, Debug, Serialize)]
pub struct Suggestion {
    #[serde(flatten)]
    pub item: Item,
    pub verdict: Verdict,
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub back: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<&'static str>,
    /// What comes back when only this goes. It shares the rest with something else. This is only
    /// known for what is safe.
    pub frees: Option<u64>,
}

pub fn suggestions(listing: &Listing, advice: &[Advice], weights: &Weights) -> Vec<Suggestion> {
    let suggestion = |(i, advice): (usize, &Advice)| Suggestion {
        item: Item {
            what: Some(advice.name),
            ..Item::new(listing, advice.id)
        },
        verdict: advice.verdict,
        why: advice.why.clone(),
        back: advice.back.clone(),
        tool: advice.tool,
        frees: weights.alone(i),
    };
    advice.iter().enumerate().map(suggestion).collect()
}

/// `strata duplicates`.
#[derive(Debug, Serialize)]
pub struct Duplicates {
    pub groups: Vec<Copies>,
    pub more: Rest,
    /// What all copies but one of each take.
    pub frees: u64,
    pub scan: Scan,
}

#[derive(Debug, Serialize)]
pub struct Copies {
    /// How much one of them takes.
    pub bytes: u64,
    pub frees: u64,
    #[serde(serialize_with = "paths")]
    pub paths: Vec<PathBuf>,
}

fn path<S: Serializer>(path: &Path, to: S) -> Result<S::Ok, S::Error> {
    to.serialize_str(&path.to_string_lossy())
}

fn paths<S: Serializer>(paths: &[PathBuf], to: S) -> Result<S::Ok, S::Error> {
    to.collect_seq(paths.iter().map(|path| path.to_string_lossy()))
}

/// Like 2026-12-25T08:30:00Z, which sorts by itself.
fn time<S: Serializer>(time: &u32, to: S) -> Result<S::Ok, S::Error> {
    match jiff::Timestamp::from_second((*time).into()) {
        Ok(at) if *time != 0 => to.collect_str(&at),
        _ => to.serialize_none(),
    }
}

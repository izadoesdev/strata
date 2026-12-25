//! What every command answers. People and programs get the same facts, and so does the window.
use crate::{
    advice::{self, Advice, Judge, Verdict, installs, irreplaceable, up_to},
    busy::Busy,
    git,
    history::{Difference, differences},
    index::{GONE, Index, Listing, Type},
    journal::{Outcome, Trashed},
    kind::{self, KINDS, Kind},
    known::{Back, What},
    mac,
    text::visible,
    weigh::Weights,
};
use serde::{Serialize, Serializer};
use std::{
    collections::HashMap,
    fs::Metadata,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// How much of what is in something says enough about it.
const INSIDE: usize = 5;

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
    /// When it was put there.
    #[serde(serialize_with = "time")]
    pub added: u32,
    /// Some of it couldn't be read, so it takes more than this says.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

impl Item {
    pub fn new(listing: &Listing, id: u32) -> Self {
        let node = &listing[id];
        let project = listing.projects.get(&id);
        let path = listing.path(id);
        let other = match node.dir() {
            true => listing.for_worktrees(id).then_some("Git worktrees"),
            false => installs(&path).then_some("Installer"),
        };
        Self {
            path: visible(&path),
            folder: node.dir(),
            kind: node.kind,
            what: node.what.name().or(other),
            bytes: node.bytes,
            files: node.files(),
            // Someone works on a project, and tools on what is in it.
            changed: project.map_or(node.changed, |project| project.changed),
            added: mac::added(&path).unwrap_or(node.created),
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
    /// Compared with a week ago, or with the first day that Strata remembers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<Since>,
    /// What Strata moved to the Trash that is still there.
    pub trash: Rest,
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
    /// What comes back when everything safe goes.
    pub frees: Option<u64>,
    pub safe: Chance,
    pub unknown: Chance,
    pub check: Chance,
    /// What Strata leaves to a command of its own.
    pub tools: Chance,
    pub only_copy: Chance,
    /// The same by what it is.
    pub groups: Vec<Group>,
}

#[derive(Debug, Default, Serialize)]
pub struct Chance {
    pub count: usize,
    pub bytes: u64,
    /// What comes back when all of it goes, if that was quick to find out.
    pub frees: Option<u64>,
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
    weights: &Weights,
    before: Option<&Index>,
    trashed: &[Trashed],
    limit: usize,
) -> Overview {
    let chance = |fits: &dyn Fn(&Advice) -> bool| {
        let some: Vec<_> = (0..advice.len()).filter(|&i| fits(&advice[i])).collect();
        Chance {
            count: some.len(),
            bytes: some.iter().map(|&i| listing[advice[i].id].bytes).sum(),
            frees: weights.together(some),
        }
    };
    let by = |verdict| chance(&|one| one.verdict == verdict && one.tool.is_none());
    let safe = by(Verdict::Safe);
    Overview {
        disk: listing
            .capacity
            .map(|(capacity, free)| Disk { capacity, free }),
        kinds: kinds(listing),
        largest: first(listing, listing.highlights.clone(), limit).0,
        clean: Chances {
            frees: safe.frees,
            safe,
            unknown: by(Verdict::Unknown),
            check: by(Verdict::Check),
            tools: Chance {
                frees: None,
                ..chance(&|one| one.tool.is_some())
            },
            only_copy: by(Verdict::OnlyCopy),
            groups: groups(listing, advice, weights, |_| true),
        },
        changes: before.map(|before| Since::day(listing, before)),
        trash: Rest {
            count: trashed.len(),
            bytes: trashed.iter().map(|item| item.frees).sum(),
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

/// Everything in a folder, the largest first.
pub fn contents(listing: &Listing, folder: u32, fits: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut ids = listing.contents(folder);
    ids.retain(|&id| listing[id].ty != Type::Small && fits(id));
    ids.sort_unstable_by_key(|&id| listing[id].rank());
    ids
}

/// The largest things anywhere, none of which is inside another. With a name, folders and files
/// that are called that.
pub fn find(index: &Index, name: Option<&str>, fits: impl Fn(u32) -> bool) -> Vec<u32> {
    let fits = |id: u32| index[id].bytes > 0 && fits(id);
    let mut found: Vec<u32> = match name {
        None => {
            let all = index.by_kind.iter().flatten().copied();
            all.filter(|&id| fits(id)).collect()
        }
        Some(name) => {
            let matches = matcher(name);
            let mut found = vec![];
            let mut pending = index.roots.clone();
            while let Some(id) = pending.pop() {
                for child in index[id].children() {
                    let node = &index[child];
                    let called = || matches(&index.name(child).to_string_lossy());
                    if node.ty != Type::Small && fits(child) && called() {
                        found.push(child);
                    } else if node.dir() {
                        pending.push(child);
                    }
                }
            }
            found
        }
    };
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

/// What people read above things that were judged alike, in the order they come in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Standing {
    verdict: Verdict,
    tool: bool,
}

impl Standing {
    pub fn new(verdict: Verdict, tool: bool) -> Self {
        Self { verdict, tool }
    }

    pub fn name(self) -> &'static str {
        self.verdict().map_or("Own command", Verdict::name)
    }

    /// Nothing when Strata leaves it to a command of its own.
    pub fn verdict(self) -> Option<Verdict> {
        (!self.tool).then_some(self.verdict)
    }

    /// Whether this isn't for Strata to clean up, so that nothing can be said about what comes back.
    pub fn stays(self) -> bool {
        self.tool || self.verdict == Verdict::OnlyCopy
    }
}

impl Advice {
    pub fn standing(&self) -> Standing {
        Standing::new(self.verdict, self.tool.is_some())
    }
}

impl Group {
    pub fn standing(&self) -> Standing {
        Standing::new(self.verdict, self.sort == Sort::Tools)
    }
}

/// Suggestions about the same sort of thing that are judged the same, so that nobody has to read a
/// hundred of them.
#[derive(Clone, Debug, Serialize)]
pub struct Group {
    pub verdict: Verdict,
    /// What they are.
    pub name: String,
    #[serde(skip)]
    pub sort: Sort,
    /// Why they can go, or why not. This is true for every one of them.
    pub why: String,
    pub count: usize,
    pub bytes: u64,
    /// What comes back when all of them go. This is only known once they are weighed.
    pub frees: Option<u64>,
    /// Where each one is in the advice.
    #[serde(skip)]
    pub members: Vec<usize>,
}

/// What puts things in the same group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sort {
    Worktrees,
    Repositories,
    Installers,
    /// They have a command of their own to clean them with.
    Tools,
    /// Older ones of what is made again and again.
    Series(String),
    Kind(Kind),
}

impl Sort {
    fn of(listing: &Listing, advice: &Advice) -> Self {
        let node = &listing[advice.id];
        match node.what {
            _ if advice.tool.is_some() => Self::Tools,
            _ if let Some(series) = &advice.series => Self::Series(series.clone()),
            What::WORKTREE => Self::Worktrees,
            What::REPOSITORY => Self::Repositories,
            _ if !node.dir() => Self::Installers,
            _ => Self::Kind(node.kind),
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Worktrees => "Git worktrees".into(),
            Self::Repositories => "Git repositories".into(),
            Self::Installers => "Installers".into(),
            Self::Tools => "With their own command".into(),
            Self::Series(name) => format!("Older {name}"),
            Self::Kind(kind) => kind.name().into(),
        }
    }

    fn why(&self, verdict: Verdict) -> &'static str {
        match (self, verdict) {
            (Self::Series(_), _) => "The newest ones stay.",
            (Self::Tools, _) => "Their own commands clean them.",
            (_, Verdict::OnlyCopy) => "Something in each is nowhere else.",
            (Self::Worktrees, Verdict::Safe) => "All committed, and nobody uses them.",
            (Self::Worktrees, _) => "All committed, but still in use.",
            (Self::Repositories, _) => "All pushed, and nobody uses them.",
            (Self::Installers, _) => "Nothing needs them after installing.",
            (_, Verdict::Safe) => "Unused, and they can be made again.",
            _ => "Something may still need them.",
        }
    }
}

/// Puts everything that `fits` in groups: what is safe first, and what gives back the most first
/// of each. What Strata leaves to other commands comes last.
pub fn groups(
    listing: &Listing,
    advice: &[Advice],
    weights: &Weights,
    fits: impl Fn(usize) -> bool,
) -> Vec<Group> {
    let mut groups: Vec<Group> = vec![];
    for (i, one) in advice.iter().enumerate().filter(|&(i, _)| fits(i)) {
        let sort = Sort::of(listing, one);
        let same = |group: &&mut Group| (group.verdict, &group.sort) == (one.verdict, &sort);
        let group = match groups.iter_mut().find(same) {
            Some(group) => group,
            None => groups.push_mut(Group {
                verdict: one.verdict,
                name: sort.name(),
                why: one.why.clone(),
                sort,
                count: 0,
                bytes: 0,
                frees: None,
                members: vec![],
            }),
        };
        group.count += 1;
        if group.count > 1 {
            group.why = group.sort.why(group.verdict).into();
        }
        group.bytes += listing[one.id].bytes;
        group.members.push(i);
    }
    for group in &mut groups {
        let tools = group.sort == Sort::Tools;
        // Nobody knows how much of it those commands take.
        let frees = weights.together(group.members.iter().copied());
        group.frees = frees.filter(|_| !tools);
        // What a few things are says more than what they have in common.
        if tools || group.count == 1 && !matches!(group.sort, Sort::Series(_)) {
            let mut names = vec![];
            for &one in &group.members {
                let what = Item::new(listing, advice[one].id).what;
                names.extend(what.filter(|what| !names.contains(what)));
            }
            match names[..] {
                [] => {}
                [one] => group.name = one.into(),
                [one, other] => group.name = format!("{one} and {other}"),
                [one, other, ..] => {
                    let more = names.len() - 2;
                    group.name = format!("{one}, {other} and {more} more");
                }
            }
        }
    }
    groups.sort_by_key(|group| {
        let space = group.frees.unwrap_or(group.bytes);
        (group.standing(), std::cmp::Reverse(space))
    });
    groups
}

/// What comes back from each folder when everything in it goes that nothing worse than this was
/// said about, if all of that was weighed. Files that several things share only come back with the
/// last one, so a folder can give back more than the folders in it do. What has a command of its
/// own to clean it doesn't count.
pub fn inside(
    listing: &Listing,
    advice: &[Advice],
    weights: &Weights,
    worst: Verdict,
) -> HashMap<u32, u64> {
    let mut inside = HashMap::<u32, Vec<usize>>::new();
    let known = up_to(worst, advice).iter().enumerate();
    for (i, one) in known.filter(|(_, one)| one.id != GONE && !one.standing().stays()) {
        let mut id = one.id;
        loop {
            inside.entry(id).or_default().push(i);
            let around = listing[id].parent;
            if around == id {
                break;
            }
            id = around;
        }
    }
    // The first volume stands for the whole startup disk.
    if let Some(&disk) = listing.roots.first()
        && let [_, data] = listing.volumes(disk)[..]
        && let Some(more) = inside.get(&data).cloned()
    {
        inside.entry(disk).or_default().extend(more);
    }
    let folders = inside.into_iter();
    let back = |(id, items)| Some((id, weights.together(items)?));
    folders.filter_map(back).collect()
}

/// `strata clean`: everything that could go.
#[derive(Debug, Serialize)]
pub struct Clean {
    /// What comes back when everything in `safe` goes, which is what `--yes` does.
    pub frees: u64,
    /// How much someone asked for. Then `safe` only has what that takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted: Option<u64>,
    /// Everything below, by what it is.
    pub groups: Vec<Group>,
    pub safe: Suggestions,
    pub unknown: Suggestions,
    pub check: Suggestions,
    pub only_copy: Suggestions,
    pub scan: Scan,
}

#[derive(Debug, Serialize)]
pub struct Suggestions {
    pub items: Vec<Suggestion>,
    pub more: Rest,
}

#[derive(Clone, Debug, Serialize)]
pub struct Suggestion {
    #[serde(flatten)]
    pub item: Item,
    #[serde(flatten)]
    pub advice: Advice,
    /// What comes back when only this goes. It shares the rest with something else. Nobody knows it
    /// for what has a command of its own.
    pub frees: Option<u64>,
}

/// `chosen` are the safe ones that would go.
pub fn clean(
    listing: &Listing,
    advice: &[Advice],
    weights: &Weights,
    chosen: &[usize],
    wanted: Option<u64>,
    limit: usize,
) -> Clean {
    let suggestions = |all: Vec<usize>| {
        let (shown, rest) = all.split_at(limit.min(all.len()));
        let suggestion = |&i: &usize| Suggestion {
            item: Item::new(listing, advice[i].id),
            advice: advice[i].clone(),
            frees: weights.alone(i).filter(|_| advice[i].tool.is_none()),
        };
        Suggestions {
            items: shown.iter().map(suggestion).collect(),
            more: Rest {
                count: rest.len(),
                bytes: rest.iter().map(|&i| listing[advice[i].id].bytes).sum(),
            },
        }
    };
    let those = |verdict: Verdict| {
        let all = 0..advice.len();
        suggestions(all.filter(|&i| advice[i].verdict == verdict).collect())
    };
    let goes = |i: usize| advice[i].verdict != Verdict::Safe || chosen.contains(&i);
    Clean {
        frees: weights.back(|i| chosen.contains(&i)),
        wanted,
        groups: groups(listing, advice, weights, goes),
        safe: suggestions(chosen.to_vec()),
        unknown: those(Verdict::Unknown),
        check: those(Verdict::Check),
        only_copy: those(Verdict::OnlyCopy),
        scan: Scan::new(listing),
    }
}

/// `strata why`: what something is, and what would happen without it.
#[derive(Debug, Serialize)]
pub struct Why {
    #[serde(flatten)]
    pub item: Item,
    #[serde(flatten)]
    pub advice: Advice,
    /// What comes back when it goes.
    pub frees: Option<u64>,
    /// What the advice is about, when this is only a part of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part_of: Option<Part>,
    /// The checkout that it is in.
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "some_path")]
    pub project: Option<PathBuf>,
    /// The program that has it open.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_by: Option<String>,
    /// Where it was downloaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// What takes the most space in it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub largest: Vec<Item>,
    /// What in it could go by itself.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
}

#[derive(Debug, Serialize)]
pub struct Part {
    #[serde(serialize_with = "path")]
    pub path: PathBuf,
    pub what: Option<&'static str>,
}

/// Everything about a folder but what comes back.
pub fn why(judge: &Judge, id: u32) -> Why {
    let listing = judge.index;
    let path = listing.path(id);
    let whole = judge.whole(id);
    let inside = contents(listing, id, |id| listing[id].bytes > 0);
    Why {
        item: Item::new(listing, id),
        advice: judge.one(whole.unwrap_or(id)),
        frees: None,
        part_of: whole.map(|whole| Part {
            path: visible(&listing.path(whole)),
            what: listing[whole].what.name(),
        }),
        project: path.parent().and_then(git::checkout).map(visible),
        used_by: judge.used_by(id).map(Into::into),
        source: None,
        largest: first(listing, inside, INSIDE).0,
        groups: vec![],
    }
}

/// The same for a file. A scan only counts small ones, so this asks the disk.
pub fn why_file(path: &Path, info: &Metadata, busy: &Busy) -> Why {
    let checkout = git::checkout(path);
    let whole = path.parent().and_then(What::around);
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
    let advice = match whole.and_then(|(_, what)| what.known()) {
        Some(known) if known.back == Back::Never => irreplaceable(0, known),
        _ => advice::file(0, path, busy).unwrap_or_else(|| Advice::new(0, Verdict::Unknown, why)),
    };
    Why {
        item: Item {
            path: visible(path),
            folder: false,
            kind: kind::file(path.file_name().unwrap_or_default()),
            what: installs(path).then_some("Installer"),
            bytes: info.blocks() * 512,
            files: 1,
            changed: info.mtime().try_into().unwrap_or(0),
            added: mac::added(path).unwrap_or(0),
            incomplete: false,
        },
        advice,
        frees: None,
        part_of: whole.map(|(whole, what)| Part {
            path: visible(whole),
            what: what.name(),
        }),
        project: checkout.map(visible),
        used_by: busy.who(path).map(|program| program.name.clone()),
        source: mac::source(path),
        largest: vec![],
        groups: vec![],
    }
}

/// `strata changes`: what takes more or less space than before.
#[derive(Debug, Serialize)]
pub struct Changes {
    #[serde(flatten)]
    pub since: Since,
    pub items: Vec<Changed>,
    pub more: Rest,
    pub scan: Scan,
}

/// How much more everything takes than before.
#[derive(Debug, Serialize)]
pub struct Since {
    #[serde(serialize_with = "time")]
    pub since: u32,
    pub by: i64,
    /// Strata remembers that day. Otherwise it only sees what was made since.
    pub remembered: bool,
}

#[derive(Debug, Serialize)]
pub struct Changed {
    #[serde(serialize_with = "path")]
    pub path: PathBuf,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub what: Option<&'static str>,
    pub by: i64,
    pub before: u64,
    pub after: u64,
}

pub fn changes(now: &Index, then: Option<&Index>, since: u32, limit: usize) -> Changes {
    let mut found = differences(now, then, since);
    let by = found.iter().map(Difference::by).sum();
    let rest = found.split_off(limit.min(found.len()));
    let items = found.into_iter().map(|found| Changed {
        by: found.by(),
        kind: found.kind,
        what: found.what.name(),
        before: found.before,
        after: found.after,
        path: found.path,
    });
    Changes {
        since: then.map_or(
            Since {
                since,
                by,
                remembered: false,
            },
            |then| Since::day(now, then),
        ),
        items: items.collect(),
        more: Rest {
            count: rest.len(),
            bytes: rest.iter().map(|rest| rest.by().unsigned_abs()).sum(),
        },
        scan: Scan::new(now),
    }
}

impl Since {
    /// Compares with a day that Strata remembers.
    pub fn day(now: &Index, then: &Index) -> Self {
        let before = |&root: &u32| {
            let (id, _) = then.locate(&now.path(root)).filter(|&(_, exact)| exact)?;
            Some(then[id].bytes)
        };
        let before: u64 = now.roots.iter().filter_map(before).sum();
        Self {
            since: then.scanned.try_into().unwrap_or(0),
            by: now.total() as i64 - before as i64,
            remembered: true,
        }
    }
}

/// What became of things that went to the Trash, came back or were deleted.
#[derive(Debug, Default, Serialize)]
pub struct Acted {
    #[serde(serialize_with = "paths")]
    pub done: Vec<PathBuf>,
    pub failed: Vec<Skipped>,
    /// What comes back once the Trash is empty, or what came back when it was emptied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frees: Option<u64>,
}

impl Acted {
    pub fn new(outcome: Outcome, frees: Option<u64>) -> Self {
        let failed = outcome.failed.into_iter().map(|(path, reason)| Skipped {
            path: visible(&path),
            reason,
        });
        let done = outcome.done.iter().map(|item| visible(&item.from));
        Self {
            done: done.collect(),
            failed: failed.collect(),
            frees,
        }
    }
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

fn some_path<S: Serializer>(some: &Option<PathBuf>, to: S) -> Result<S::Ok, S::Error> {
    match some {
        Some(some) => path(some, to),
        None => to.serialize_none(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn the_startup_disk_is_one_folder() {
        let index = demo::disk().0;
        let judged = demo::judged(&index);
        let listing = Listing::new(index);
        let disk = listing.roots[0];
        let top = contents(&listing, disk, |_| true);
        for on_either in ["System", "Users"] {
            assert!(top.iter().any(|&id| listing.name(id) == on_either));
        }
        let weights = judged.weights.as_ref().unwrap();
        let safe = inside(&listing, &judged.advice, weights, Verdict::Safe);
        let all = advice::safe(&judged.advice).len();
        assert_eq!(safe.get(&disk).copied(), weights.together(0..all));
        // The window keeps what just went in its place, and starts without a disk.
        let mut advice = judged.advice.clone();
        advice[0].id = GONE;
        let rest = inside(&listing, &advice, weights, Verdict::Safe);
        assert_eq!(rest.get(&disk).copied(), weights.together(1..all));
        assert!(rest[&disk] < safe[&disk]);
        assert!(inside(&Listing::default(), &[], weights, Verdict::Check).is_empty());
    }
}

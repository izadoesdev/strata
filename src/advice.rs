//! What could go, judged the way a careful person would: what each thing is, whether something
//! still needs it, what would be lost with it, and how it comes back.
use crate::{
    busy::{Busy, Program},
    engine,
    git::{self, State},
    index::{GONE, Index, LARGE, LISTED, Listing, Node},
    kind::Kind,
    known::{Back, Known, What},
    mac,
    memory::Memory,
    scan::{self, Change},
    text::{argument, days_ago, place, span, unix_now, when},
    weigh::{Weights, weigh},
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs,
    io::ErrorKind,
    iter::successors,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, atomic::AtomicU64},
};

/// Days without a change before what a project's tools made counts as left behind.
const RESTING: u32 = 14;
/// The same for a worktree. Git makes it again in seconds.
const TREE_RESTING: u32 = 7;
/// The same for one that has nothing the main branch doesn't have.
const TREE_FINISHED: u32 = 2;
/// The same for a repository that is on a server too.
const FORGOTTEN: u32 = 180;
/// How many of the newest in a series aren't old, such as the last builds of an app.
const NEWEST: usize = 3;

/// Where answers that take a while are kept.
const MEMORY: &str = "judged";

/// What there is to say about something that Strata knows nothing about.
const SOMEONES: &str = "Only you know whether you still need it.";
const STASHED: &str = "Changes that you stashed are only here.";
const APART: &str = "Its last commit isn’t on any branch.";

/// How many checkouts to ask Git about at once. More of them only wait for each other.
const GITS: usize = 6;
static POOL: LazyLock<rayon::ThreadPool> = LazyLock::new(|| {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(GITS);
    pool.build().expect("a few threads")
});

/// Whether something can go. More speaks against it with each of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Nothing needs it, and nothing is lost.
    Safe,
    /// Only a person can tell.
    Unknown,
    /// Nothing is lost, but someone or something may still need it.
    Check,
    /// Something in it is nowhere else.
    OnlyCopy,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Self::Safe => "Safe",
            Self::Check => "Check first",
            Self::OnlyCopy => "Only copy",
            Self::Unknown => "Up to you",
        }
    }
}

/// What Strata thinks of something that takes space.
#[derive(Clone, Debug, Serialize)]
pub struct Advice {
    #[serde(skip)]
    pub id: u32,
    pub verdict: Verdict,
    /// Why, or why not.
    pub why: String,
    /// The command that makes it again, when it takes one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub back: Option<String>,
    /// The command to clean it with, when that is better than moving it to the Trash.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<&'static str>,
    /// What newer ones next to it are called too, such as `builds/App-*`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
}

impl Advice {
    pub fn new(id: u32, verdict: Verdict, why: &str) -> Self {
        Self {
            id,
            verdict,
            why: why.into(),
            back: None,
            tool: None,
            series: None,
        }
    }

    /// Whether Strata would suggest it, and doesn't only answer someone who asks.
    fn offered(&self) -> bool {
        self.verdict != Verdict::Unknown || self.series.is_some()
    }
}

/// The ones that are safe, which always come first.
pub fn safe(advice: &[Advice]) -> &[Advice] {
    up_to(Verdict::Safe, advice)
}

/// The ones that nothing worse than this was said about.
pub fn up_to(worst: Verdict, advice: &[Advice]) -> &[Advice] {
    let count = advice.partition_point(|advice| advice.verdict <= worst);
    &advice[..count]
}

/// What a judgement goes by.
pub struct Judge<'index> {
    pub index: &'index Listing,
    pub busy: Busy,
    /// What Git said about checkouts that haven't changed since, for example.
    memory: Memory,
    before: Option<u32>,
    /// The checkout around a place that was scanned, by the id of that place.
    outside: HashMap<u32, PathBuf>,
    /// Checkouts in what tools made, by each of those folders around them.
    hidden: HashMap<u32, Vec<u32>>,
}

/// What Git says about a checkout.
#[derive(Default, Serialize, Deserialize)]
struct Checked {
    /// Something that nothing else has.
    lost: Option<String>,
    branch: Option<String>,
    /// The command that makes it again.
    back: Option<String>,
}

impl<'index> Judge<'index> {
    /// Judges by what is running now. Things count as left behind when they haven't changed since
    /// `before`. Without a time, that depends on what they are.
    pub fn new(index: &'index Listing, before: Option<u32>) -> Self {
        Self::by(index, before, Busy::now(), Memory::open(MEMORY))
    }

    /// The same, but asks everything again. Nothing should go because of what was true before.
    pub fn again(index: &'index Listing, before: Option<u32>) -> Self {
        Self::by(index, before, Busy::now(), Memory::default())
    }

    /// Forgets what every judgement so far found out.
    pub fn forget() {
        Memory::forget(MEMORY);
    }

    fn by(index: &'index Listing, before: Option<u32>, busy: Busy, memory: Memory) -> Self {
        let outside = |&root: &u32| {
            let checkout = git::checkout(index.path(root).parent()?)?.to_owned();
            Some((root, checkout))
        };
        let outside = index.roots.iter().filter_map(outside).collect();
        let mut hidden: HashMap<u32, Vec<u32>> = HashMap::new();
        for &checkout in &index.hidden {
            let up = |&id: &u32| Some(index[id].parent).filter(|&parent| parent != id);
            let around = successors(Some(checkout), up);
            for made in around.take_while(|&id| !index[id].plain()) {
                hidden.entry(made).or_default().push(checkout);
            }
        }
        Self {
            index,
            busy,
            memory,
            before,
            outside,
            hidden,
        }
    }

    /// Looks at everything that could go: what is safe first, and the largest first of each.
    pub fn all(&self) -> Vec<Advice> {
        POOL.install(|| self.everything())
    }

    fn everything(&self) -> Vec<Advice> {
        let index = self.index;
        let worth = |id: u32| index[id].bytes >= LISTED && !index[id].incomplete();
        // Git makes a worktree again in seconds, but nobody wants to clone what they work on.
        let candidate = |id: u32| {
            let worktree = index.projects[&id].worktree;
            worth(id) && (worktree || self.rested(self.worked(id), FORGOTTEN))
        };
        let checkouts = index.projects.keys().copied();
        let checkouts: Vec<_> = checkouts.filter(|&id| candidate(id)).collect();
        let checkouts = checkouts.into_par_iter().map(|id| self.checkout(id));
        let offered = |advice: &Advice| {
            index[advice.id].what == What::WORKTREE || advice.verdict == Verdict::Check
        };
        let mut advice: Vec<_> = checkouts.filter(offered).collect();

        // What is in a worktree goes with it, or by itself when the worktree has to stay. In
        // between, it needs a better reason than the worktree.
        let trees = advice.iter().map(|tree| (tree.id, tree.verdict));
        let trees: HashMap<u32, Verdict> = trees.collect();
        let tree = |mut id: u32| loop {
            id = index[id].parent;
            match trees.get(&id) {
                Some(&verdict) if index[id].what == What::WORKTREE => break Some(verdict),
                _ if index[id].parent == id => break None,
                _ => {}
            }
        };
        let ids = index.suggestions.iter().copied();
        let ids: Vec<_> = ids
            .filter(|&id| worth(id) && tree(id) != Some(Verdict::Safe))
            .collect();
        let comes_back = |id: &u32| {
            let known = index[*id].what.known();
            known.is_some_and(|known| known.back != Back::Never)
        };
        let made: Vec<_> = ids.iter().copied().filter(comes_back).collect();
        let kept = self.kept(&made);
        let made = ids.par_iter().filter(|id| !kept.contains(id));
        let made = made.map(|&id| self.inside(id).unwrap_or_else(|| self.made(id)));
        let made: Vec<_> = made.collect();
        let rest = made.into_iter().chain(self.outgrown());
        let rest = rest.filter(|advice| match tree(advice.id) {
            None | Some(Verdict::OnlyCopy) => true,
            Some(_) => advice.verdict == Verdict::Safe,
        });
        advice.extend(rest.collect::<Vec<_>>());
        advice.extend(self.installers());
        advice.sort_unstable_by_key(|advice| (advice.verdict, index[advice.id].rank()));
        advice
    }

    /// How much comes back for any choice from these. That can take a while, but only once a day.
    /// `None` when someone wanted to `stop` before that.
    pub fn weigh(
        &self,
        advice: &[Advice],
        seen: &AtomicU64,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Option<Weights> {
        let ids: Vec<_> = advice.iter().map(|advice| advice.id).collect();
        let about: Vec<_> = ids.iter().map(|&id| mark(&self.index[id])).collect();
        // Files elsewhere can start or stop sharing their space at any time.
        let today = unix_now() / 86_400;
        let question = format!("weights {today} {about:?}");
        let paths: Vec<_> = ids.iter().map(|&id| self.index.path(id)).collect();
        let weigh = || weigh(&paths, seen, stop);
        let known = self.memory.ask(question, weigh)?;
        // Anyone can change the file that this may be from.
        if known.fit(paths.len()) {
            return Some(known);
        }
        weigh()
    }

    /// Why some of these shouldn't go after all, looking at everything again. A program may have
    /// started, or someone may have changed something.
    pub fn doubts(&self, advice: &[&Advice]) -> HashMap<u32, String> {
        let newer = self.newer(advice);
        let moved = newer.as_ref().map(|newer| newer.follow(self.index));
        let newer = newer.map(|newer| Listing::new(newer.into()));
        let index = newer.as_ref().unwrap_or(self.index);
        let now = Judge::again(index, self.before);
        let doubt = |advice: &&Advice| {
            let id = advice.id;
            let again = if self.index[id].dir() {
                match moved.as_ref().map_or(id, |moved| moved[id as usize]) {
                    GONE => return Some((id, "It isn’t there any more.".into())),
                    id => now.one(id),
                }
            } else {
                file(id, &self.index.path(id), &now.busy)?
            };
            let withdrawn = advice.offered() && !again.offered();
            let worse = again.verdict > advice.verdict || again.tool.is_some();
            let why = match &*again.why {
                SOMEONES if withdrawn => "Strata doesn’t suggest it any more.".into(),
                _ => again.why,
            };
            (worse || withdrawn).then_some((id, why))
        };
        POOL.install(|| advice.par_iter().filter_map(doubt).collect())
    }

    /// The index with everything that changed since it was made, and that these depend on.
    fn newer(&self, advice: &[&Advice]) -> Option<Index> {
        let ids = advice.iter().map(|advice| advice.id);
        let folders = ids.filter(|&id| self.index[id].dir());
        let around = |id: u32| match self.index[id].what.known() {
            Some(known) if known.project => self.project(id).1,
            _ => id,
        };
        // The folder that something is in says whether it is still there.
        let changes = folders
            .map(around)
            .flat_map(|id| [(id, true), (self.index[id].parent, false)]);
        let changes: Vec<_> = changes
            .map(|(id, deep)| Change {
                path: self.index.path(id),
                deep,
            })
            .collect();
        if changes.is_empty() {
            return None;
        }
        let progress = Arc::default();
        engine::catch_up(self.index, vec![], &progress)
            .or_else(|| scan::refresh(self.index, changes, &progress).ok()?)
    }

    /// What there is to say about each of these, or about what they are only a part of.
    pub fn each(&self, ids: &[u32]) -> Vec<Advice> {
        let whole = |&id: &u32| self.whole(id).unwrap_or(id);
        let ids: Vec<_> = ids.iter().map(whole).collect();
        // Many of them can be a part of the same thing.
        let once: HashSet<_> = ids.iter().copied().collect();
        let once = once.into_par_iter().map(|id| (id, self.one(id)));
        let advice: HashMap<_, _> = POOL.install(|| once.collect());
        ids.iter().map(|id| advice[id].clone()).collect()
    }

    /// What there is to say about something with everything in it, whatever it is.
    pub fn one(&self, id: u32) -> Advice {
        let advice = self.about(id);
        if advice.verdict < Verdict::Check && self.index[id].incomplete() {
            return Advice::new(id, Verdict::Check, "Strata couldn’t read all of it.");
        }
        advice
    }

    fn about(&self, id: u32) -> Advice {
        let node = &self.index[id];
        if !node.dir() {
            let advice = file(id, &self.index.path(id), &self.busy);
            return advice.unwrap_or_else(|| Advice::new(id, Verdict::Unknown, SOMEONES));
        }
        if node.what.checkout() {
            return self.checkout(id);
        }
        if let Some(advice) = self.inside(id) {
            return advice;
        }
        if node.plain()
            && let Some(program) = self.worker(&self.index.path(id))
        {
            return Advice::new(id, Verdict::Check, &program.using());
        }
        if node.plain() || node.what.app() {
            let older = self.older(node.parent).into_iter();
            let older = older.filter(|older| older.id == id).collect();
            if let Some(older) = self.left_alone(older).pop() {
                return older;
            }
        }
        let why = match node.what.known() {
            Some(known) if known.back == Back::Each => {
                "It holds separate things, so look at them one by one."
            }
            Some(known) if known.back == Back::Keep && !known.note.is_empty() => known.note,
            Some(known) if known.back == Back::Never => return irreplaceable(id, known),
            _ if !self.kept(&[id]).is_empty() => "Git keeps files in it.",
            Some(known) if known.back != Back::Keep => return self.made(id),
            _ => SOMEONES,
        };
        Advice::new(id, Verdict::Unknown, why)
    }

    /// What speaks most against losing everything in a folder, if Strata knows of anything.
    fn inside(&self, folder: u32) -> Option<Advice> {
        let path = self.index.path(folder);
        let (mut found, mut hidden) = (vec![], vec![]);
        let mut pending = vec![folder];
        while let Some(id) = pending.pop() {
            let node = &self.index[id];
            let back = node.what.known().map(|known| known.back);
            let apart = node.what.checkout() || matches!(back, Some(Back::Never | Back::Tool(_)));
            if apart && id != folder {
                found.push(id);
            } else if node.plain() {
                pending.extend(node.children());
            } else {
                hidden.extend(self.hidden.get(&id).into_iter().flatten().copied());
            }
        }
        // Everything in one that a tool made is on a server, until someone works there.
        let lost = |id: u32| {
            let path = self.index.path(id);
            let lost = git::checked_out(&path).then(|| self.checked(id, &path).lost)??;
            Some(Advice::new(id, Verdict::OnlyCopy, &lost))
        };
        let found: Vec<_> = POOL.install(|| {
            let hidden = hidden.into_par_iter().filter_map(lost);
            let found = found.into_par_iter().map(|id| self.one(id));
            found.chain(hidden).collect()
        });
        let about = |advice: &Advice| {
            let inner = self.index.path(advice.id);
            let name = inner.strip_prefix(&path).unwrap_or(&inner).display();
            format!("{name}: {}", advice.why)
        };
        let lost = found.iter();
        let lost = lost.filter(|advice| advice.verdict == Verdict::OnlyCopy);
        let rank = |advice: &&Advice| self.index[advice.id].rank();
        if let Some(largest) = lost.clone().min_by_key(rank) {
            let more = match lost.count() - 1 {
                0 => String::new(),
                1 => " One more thing in it is nowhere else.".into(),
                more => format!(" {more} more things in it are nowhere else."),
            };
            let why = about(largest) + &more;
            return Some(Advice::new(folder, Verdict::OnlyCopy, &why));
        }
        let managed = found.iter().find(|advice| advice.tool.is_some())?;
        Some(Advice::new(folder, Verdict::Check, &about(managed)))
    }

    /// The outermost thing that something is part of, such as the `node_modules` around a package.
    pub fn whole(&self, id: u32) -> Option<u32> {
        let mut whole = None;
        let mut inner = id;
        while self.index[inner].parent != inner {
            inner = self.index[inner].parent;
            let what = self.index[inner].what;
            if what.checkout() {
                break;
            }
            if what.known().is_some() && !what.each() {
                whole = Some(inner);
            }
        }
        whole
    }

    /// The program that uses something right now, if any.
    pub fn used_by(&self, id: u32) -> Option<&str> {
        let program = self.busy.who(&self.index.path(id))?;
        Some(&program.name)
    }

    /// The same, but not a shell, which only waits there.
    fn worker(&self, path: &Path) -> Option<&Program> {
        self.busy.who(path).filter(|program| !program.shell)
    }

    /// When someone last changed something in a checkout, or in one inside it that goes with it.
    fn worked(&self, id: u32) -> u32 {
        let project = &self.index.projects[&id];
        let nested = project.nested.iter().map(|&id| self.worked(id));
        nested.fold(project.changed, u32::max)
    }

    fn rested(&self, changed: u32, usual: u32) -> bool {
        changed != 0 && changed < self.before.unwrap_or_else(|| days_ago(usual))
    }

    fn checkout(&self, id: u32) -> Advice {
        let path = self.index.path(id);
        let checked = self.checked(id, &path);
        if let Some(lost) = &checked.lost {
            return Advice::new(id, Verdict::OnlyCopy, lost);
        }
        // Git says nothing about what is in the folders that it ignores.
        let inside = self.inside(id);
        if let Some(inside) = &inside
            && inside.verdict == Verdict::OnlyCopy
        {
            return inside.clone();
        }
        let worktree = self.index.projects[&id].worktree;
        let merged = worktree.then(|| self.merged(&path)).flatten();
        let (usual, kept) = if let Some(main) = merged {
            (TREE_FINISHED, format!("Everything in it is in “{main}”."))
        } else if worktree {
            let kept = match &checked.branch {
                Some(branch) => format!("“{branch}” stays in the repository"),
                None => "other branches have its last commit".into(),
            };
            (
                TREE_RESTING,
                format!("Everything is committed, and {kept}."),
            )
        } else {
            (FORGOTTEN, "All of it is pushed.".into())
        };
        let changed = self.worked(id);
        let rested = self.rested(changed, usual);
        let (verdict, since) = match self.busy.who(&path) {
            Some(program) if program.shell => (Verdict::Check, "A terminal is open in it.".into()),
            Some(program) => (Verdict::Check, program.using()),
            None if let Some(inside) = inside => (Verdict::Check, inside.why),
            None if !rested => (Verdict::Check, format!("You changed it {}.", when(changed))),
            None => {
                let verdict = if worktree {
                    Verdict::Safe
                } else {
                    Verdict::Check
                };
                (verdict, format!("Unchanged for {}.", span(changed)))
            }
        };
        Advice {
            back: checked.back,
            ..Advice::new(id, verdict, &format!("{since} {kept}"))
        }
    }

    /// The main branch, if it has all the work in this checkout.
    fn merged(&self, path: &Path) -> Option<String> {
        let branches = (git::stamp(path), git::gathered(path));
        let question = format!("merged {} {branches:?}", path.display());
        self.memory.ask(question, || git::merged(path))
    }

    fn checked(&self, id: u32, path: &Path) -> Checked {
        let node = &self.index[id];
        // Nobody can delete the branch that a worktree is on. Anything else can go by all of them.
        let bound = node.what == What::WORKTREE && git::branch(path).is_some();
        let refs = (!bound).then(|| git::refs(path)).flatten();
        // This changes with anything that Git would answer differently about.
        let about = (mark(node), git::stamp(path), refs);
        let question = format!("{} {about:?}", path.display());
        let mut problem = "Git couldn’t check it.".to_owned();
        let checked = self.memory.ask(question, || {
            let state = git::state(path).map_err(|reason| problem = format!("{reason}."));
            let state = state.ok()?;
            let here = argument(&place(path));
            let mut checked = Checked::default();
            if !node.what.checkout() {
                checked.lost = self.work(id, path, &state);
            } else if node.what == What::WORKTREE {
                let main = git::main_checkout(path)?;
                checked.lost = self.lost(id, path, &state, Some(&main), false);
                let commit = state.commit.get(..12).unwrap_or(&state.commit);
                let start = argument(state.branch.as_deref().unwrap_or(commit));
                let main = argument(&place(&main));
                // Without -f, Git refuses because it remembers the folder.
                checked.back = Some(format!("git -C {main} worktree add -f {here} {start}"));
            } else {
                let remote = git::remote(path);
                checked.lost = self.lost(id, path, &state, None, remote.is_some());
                checked.back =
                    remote.map(|remote| format!("git clone {} {here}", argument(&remote)));
            }
            checked.branch = state.branch;
            Some(checked)
        });
        checked.unwrap_or_else(|| Checked {
            lost: Some(problem),
            ..Default::default()
        })
    }

    /// What someone did in a checkout that a tool made. A server has everything else in it.
    fn work(&self, id: u32, path: &Path, state: &State) -> Option<String> {
        let linked = git::linked(path);
        let made = self.index[self.whole(id).unwrap_or(id)].what.known();
        // Tools leave notes of their own in what they keep for every project.
        let noted = !linked && made.is_some_and(|known| !known.project);
        let empty = |file: &Path| {
            let info = path.join(file).symlink_metadata();
            info.is_ok_and(|info| info.is_file() && info.len() == 0)
        };
        let new = state.untracked.iter();
        let new = new.filter(|file| !noted && !output(file) && !empty(file));
        let changes = state.changed + new.count() as u64;
        if changes > 0 {
            return Some(not(changes, "change", "committed"));
        }
        // The repository of a worktree keeps what was stashed, and every branch.
        let why = match linked {
            false if state.stashed > 0 => STASHED,
            false if git::authored(path) => "Commits in it aren’t on any server.",
            true if !state.kept => APART,
            _ => return None,
        };
        Some(why.into())
    }

    /// What nothing but this checkout has. Only a worktree has a `main` one.
    fn lost(
        &self,
        id: u32,
        path: &Path,
        state: &State,
        main: Option<&Path>,
        remote: bool,
    ) -> Option<String> {
        let changes = state.changed + state.untracked.len() as u64;
        if changes > 0 {
            return Some(not(changes, "change", "committed"));
        }
        if state.submodules {
            return Some("It has submodules, which Strata doesn’t check.".into());
        }
        if main.is_none() {
            match git::unpushed(path) {
                _ if state.empty => return Some("Nothing in it was ever committed.".into()),
                _ if !remote => return Some("It isn’t on any server.".into()),
                None => return Some("Git couldn’t check it.".into()),
                Some(0) => {}
                Some(count) => return Some(not(count, "commit", "pushed")),
            }
            if state.stashed > 0 {
                return Some(STASHED.into());
            }
            if git::has_worktrees(path) {
                return Some("Its worktrees need it.".into());
            }
        }
        if !state.kept {
            return Some(APART.into());
        }
        let only = self.only_here(id, path, main, &state.ignored);
        let first = only.first()?.to_string_lossy();
        let first = first.trim_end_matches('/');
        Some(match only.len() - 1 {
            0 => format!("{first} is only here, because Git ignores it."),
            more => format!("{first} and {more} more are only here, because Git ignores them."),
        })
    }

    /// Ignored files that a person or a program put here, and that the main checkout doesn't have.
    fn only_here<'a>(
        &self,
        id: u32,
        path: &Path,
        main: Option<&Path>,
        ignored: &'a [PathBuf],
    ) -> Vec<&'a Path> {
        let another = |file: &Path| {
            let there = main.map(|main| main.join(file));
            copied(&path.join(file), there.as_deref())
        };
        let ignored = ignored.iter().map(PathBuf::as_path);
        ignored
            .filter(|file| !self.output(id, file) && !another(file))
            .collect()
    }

    /// Whether tools made this, going by its name and what is in it. Git ignores it too. Nobody
    /// misses an empty folder.
    fn output(&self, checkout: u32, file: &Path) -> bool {
        let mut folder = checkout;
        for part in file {
            let mut inside = self.index[folder].children();
            let next = inside.find(|&id| self.index[id].dir() && self.index.name(id) == part);
            let Some(next) = next else {
                return output(file);
            };
            folder = next;
            let known = self.index[folder].what.known();
            if known.is_some_and(|known| !matches!(known.back, Back::Keep | Back::Never)) {
                return true;
            }
        }
        let empty = self.index[folder].files() == 0 && !self.index[folder].incomplete();
        empty || output(file) && !self.someones(folder)
    }

    /// Whether there is something large in a folder that people make, and tools rarely do.
    fn someones(&self, folder: u32) -> bool {
        use Kind::{Databases, Documents, Media, Models};
        let mut inside = self.index[folder].children();
        inside.any(|id| {
            let node = &self.index[id];
            let theirs = matches!(node.kind, Media | Models | Databases | Documents);
            node.bytes >= LARGE && (theirs || node.dir() && self.someones(id))
        })
    }

    /// Folders with files that Git keeps, or might. They are more than what a tool made.
    fn kept(&self, ids: &[u32]) -> HashSet<u32> {
        let mut checkouts: HashMap<PathBuf, Vec<u32>> = HashMap::new();
        for &id in ids {
            if let Some((checkout, _)) = self.around(id) {
                checkouts.entry(checkout).or_default().push(id);
            }
        }
        let kept = checkouts.into_par_iter().flat_map_iter(|(checkout, ids)| {
            let paths: Vec<_> = ids.iter().map(|&id| self.index.path(id)).collect();
            let question = format!("tracked {paths:?} {:?}", git::stamp(&checkout));
            let kept: Option<Vec<PathBuf>> = self
                .memory
                .ask(question, || git::tracked(&checkout, &paths));
            let ids = ids.into_iter().zip(paths);
            ids.filter(move |(_, path)| kept.as_ref().is_none_or(|kept| kept.contains(path)))
                .map(|(id, _)| id)
        });
        kept.collect()
    }

    /// The checkout that something is in, and the id of that or of the part that was scanned.
    fn around(&self, mut id: u32) -> Option<(PathBuf, u32)> {
        while self.index[id].parent != id {
            id = self.index[id].parent;
            if self.index[id].what.checkout() {
                return Some((self.index.path(id), id));
            }
        }
        Some((self.outside.get(&id)?.clone(), id))
    }

    /// The same, or the folder that something is in when nobody uses Git there.
    fn project(&self, id: u32) -> (PathBuf, u32) {
        let parent = self.index[id].parent;
        self.around(id)
            .unwrap_or_else(|| (self.index.path(parent), parent))
    }

    /// Something that a tool made.
    fn made(&self, id: u32) -> Advice {
        let known = self.index[id].what.known().expect("something known");
        let mut advice = Advice::new(id, Verdict::Check, "");
        if let Back::Tool(command) = known.back {
            advice.tool = Some(command);
        }
        if known.project {
            self.part_of_project(&mut advice, known.back);
            return advice;
        }
        use Verdict::*;
        // That a program uses it says less than that it never comes back.
        let who = self.busy.who(&self.index.path(id));
        let who = who.filter(|_| known.back != Back::Never);
        let (verdict, why) = match known.back {
            _ if let Some(program) = who => (Check, program.using()),
            Back::Itself => (Safe, "Whatever made it makes it again.".into()),
            Back::Download => (Safe, "It downloads again when needed.".into()),
            Back::Run(command) => {
                advice.back = Some(command.into());
                let why = "What uses it stops working without it.";
                (Check, why.into())
            }
            Back::Tool(_) => (Check, "Its own command cleans it.".into()),
            _ => return irreplaceable(id, known),
        };
        advice.verdict = verdict;
        advice.why = match (who, known.note) {
            (Some(_), _) | (_, "") => why,
            (None, note) if advice.tool.is_some() => format!("{why} {note}"),
            // It says more than what goes for everything like it.
            (None, note) => note.into(),
        };
        advice
    }

    fn part_of_project(&self, advice: &mut Advice, back: Back) {
        let id = advice.id;
        let path = self.index.path(id);
        let (project, scanned) = self.project(id);
        let used = self.worker(&project);
        let mut listed = true;
        advice.back = match back {
            Back::Run(command) => Some(command.into()),
            Back::Listed(files) => {
                let command = listed_by(files, &path, &project);
                listed = command.is_some();
                command.map(Into::into)
            }
            _ => None,
        };
        let newest = match self.index.projects.get(&scanned) {
            Some(project) => project.changed,
            // Only Git can say something about the parts that weren't scanned.
            None => {
                let changed = self.index.project(scanned).changed;
                changed.max(git::touched(&project))
            }
        };
        let changed = newest.max(self.index[id].changed);
        let rested = self.rested(changed, RESTING);
        if used.is_none() && listed && rested {
            advice.verdict = Verdict::Safe;
        }
        advice.why = if let Some(program) = used {
            format!("{} is running in this project.", program.name)
        } else if !listed {
            "No lockfile lists the versions.".into()
        } else if rested {
            format!("Project unchanged for {}.", span(changed))
        } else {
            format!("You worked on this project {}.", when(changed))
        };
    }

    /// Older ones of what something makes again and again, such as builds of every version of an
    /// app. Their names and dates say so, but only a person knows whether they are done with them.
    fn outgrown(&self) -> Vec<Advice> {
        let index = self.index;
        let roots = index.roots.iter();
        let roots = roots.map(|root| (*root, self.outside.contains_key(root)));
        let mut pending: Vec<_> = roots.collect();
        let mut found = vec![];
        while let Some((folder, inside)) = pending.pop() {
            let inside = inside || index[folder].what.checkout();
            let older = if inside { self.older(folder) } else { vec![] };
            let large = |&id: &u32| index[id].plain() && index[id].bytes >= LARGE;
            let more = index[folder].children().filter(large);
            let more = more.filter(|&id| !older.iter().any(|older| older.id == id));
            pending.extend(more.map(|id| (id, inside)));
            found.extend(older);
        }
        self.left_alone(found)
    }

    /// Folders in this one that only differ in their numbers from newer ones.
    fn older(&self, folder: u32) -> Vec<Advice> {
        let index = self.index;
        let mut all: HashMap<String, Vec<u32>> = HashMap::new();
        for id in index[folder].children() {
            let node = &index[id];
            let one = (node.plain() || node.what.app()) && !node.what.checkout();
            if one && node.bytes >= LISTED && !node.incomplete() {
                let name = index.name(id).to_string_lossy();
                all.entry(series(&name)).or_default().push(id);
            }
        }
        let mut older = vec![];
        for (name, mut ids) in all {
            ids.sort_unstable_by_key(|&id| (Reverse(index[id].changed), id));
            let [newest, oldest] = [0, ids.len() - 1].map(|i| index[ids[i]].changed);
            // The parts of one thing are made together.
            if !name.contains('*') || newest - oldest < 86_400 {
                continue;
            }
            let name = format!("{}/{name}", index.name(folder).display());
            let rested = |&(_, &id): &(usize, &u32)| self.rested(index[id].changed, 1);
            let rest = ids.iter().enumerate().skip(NEWEST).filter(rested);
            older.extend(rest.map(|(newer, &id)| Advice {
                series: Some(name.clone()),
                ..Advice::new(
                    id,
                    Verdict::Unknown,
                    &format!("There are {newer} newer ones next to it."),
                )
            }));
        }
        older
    }

    /// The ones of these that nobody put in Git, and that nothing in them speaks for.
    fn left_alone(&self, found: Vec<Advice>) -> Vec<Advice> {
        let mut checkouts: HashMap<PathBuf, HashMap<PathBuf, Advice>> = HashMap::new();
        for advice in found {
            if let Some((checkout, _)) = self.around(advice.id) {
                let path = self.index.path(advice.id);
                checkouts.entry(checkout).or_default().insert(path, advice);
            }
        }
        let checkouts = checkouts.into_par_iter();
        let found = checkouts.flat_map_iter(|(checkout, mut found)| {
            let paths: Vec<_> = found.keys().cloned().collect();
            let paths = git::ignored(&checkout, &paths);
            let kept = git::tracked(&checkout, &paths);
            let paths = paths.into_iter();
            let paths = paths.filter(|path| kept.as_ref().is_some_and(|kept| !kept.contains(path)));
            let paths = paths.filter(|path| self.worker(path).is_none());
            let found: Vec<_> = paths.filter_map(|path| found.remove(&path)).collect();
            found
                .into_iter()
                .filter(|advice| self.inside(advice.id).is_none())
        });
        found.collect()
    }

    fn installers(&self) -> impl Iterator<Item = Advice> {
        let found = self.index.large.iter().copied();
        found.filter_map(|id| installer(id, &self.index.path(id)))
    }
}

/// Different after anything in a folder changed.
fn mark(node: &Node) -> (u64, u32, u64, u64) {
    (node.inode, node.changed, node.bytes, node.amount)
}

/// Such as “2 changes aren’t committed.”
fn not(count: u64, what: &str, how: &str) -> String {
    let (s, are) = if count == 1 {
        ("", "isn’t")
    } else {
        ("s", "aren’t")
    };
    format!("{count} {what}{s} {are} {how}.")
}

/// What there is to say about a file by itself, if anything.
pub fn file(id: u32, path: &Path, busy: &Busy) -> Option<Advice> {
    let used = busy.who(path);
    let used = used.map(|program| Advice::new(id, Verdict::Check, &program.using()));
    used.or_else(|| installer(id, path))
}

/// Whether this is a disk image or a package that someone downloaded to install something.
pub fn installs(path: &Path) -> bool {
    let extension = path.extension().and_then(OsStr::to_str);
    let folder = path
        .parent()
        .is_some_and(|folder| folder.ends_with("Downloads"));
    folder && matches!(extension, Some("dmg" | "pkg" | "xip"))
}

/// What there is to say about something that was downloaded to install something, if it was.
fn installer(id: u32, path: &Path) -> Option<Advice> {
    installs(path).then(|| {
        let why = match mac::added(path) {
            Some(downloaded) if downloaded != 0 => {
                format!("You downloaded it {}.", when(downloaded))
            }
            _ => "Nothing needs it after installing.".into(),
        };
        Advice::new(id, Verdict::Check, &why)
    })
}

/// A name with `*` for its numbers, dates and hashes, which is the same for all of a series.
fn series(name: &str) -> String {
    let mut series = String::new();
    let mut rest = name;
    while let Some(first) = rest.chars().next() {
        let word = rest.find(|c: char| !c.is_ascii_alphanumeric());
        let (word, after) = rest.split_at(word.unwrap_or(rest.len()).max(first.len_utf8()));
        rest = after;
        let digit = |c: char| c.is_ascii_digit();
        let hash = word.len() >= 7 && word.chars().all(|c| c.is_ascii_hexdigit());
        if hash && word.contains(digit) {
            series.push('*');
            continue;
        }
        for c in word.chars() {
            if !digit(c) {
                series.push(c);
            } else if !series.ends_with('*') {
                series.push('*');
            }
        }
    }
    // One number or date can have several parts.
    for between in ["*.*", "*-*", "*_*", "* *"] {
        while series.contains(between) {
            series = series.replace(between, "*");
        }
    }
    series
}

/// What there is to say about something that nothing makes again.
pub fn irreplaceable(id: u32, known: &Known) -> Advice {
    let why = format!("It doesn’t come back. {}", known.note);
    Advice::new(id, Verdict::OnlyCopy, why.trim_end())
}

/// The command for the first of these files that is around something, up to its project.
fn listed_by(files: &[(&str, &'static str)], path: &Path, project: &Path) -> Option<&'static str> {
    let folders = path.ancestors().skip(1);
    let mut folders = folders.take_while(|folder| folder.starts_with(project));
    folders.find_map(|folder| {
        let mut files = files.iter();
        let found = files.find(|(file, _)| folder.join(file).exists());
        found.map(|&(_, command)| command)
    })
}

/// Whether nothing is lost with a file, because the other one has the same contents.
fn copied(here: &Path, there: Option<&Path>) -> bool {
    let info = match here.symlink_metadata() {
        Ok(info) => info,
        Err(error) => return error.kind() == ErrorKind::NotFound,
    };
    // Comparing a large one takes too long.
    let small = info.is_file() && info.len() < 1 << 20;
    let there = there.filter(|there| {
        let there = there.symlink_metadata();
        small && there.is_ok_and(|there| there.is_file() && there.len() == info.len())
    });
    let same = |there| matches!((fs::read(here), fs::read(there)), (Ok(a), Ok(b)) if a == b);
    info.is_symlink() || there.is_some_and(same)
}

/// Whether tools use this name for what they make, when Git ignores it too.
fn output(path: &Path) -> bool {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let name = &*name.to_ascii_lowercase();
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    matches!(
        name,
        "dist"
            | "build"
            | "out"
            | "coverage"
            | "htmlcov"
            | "tmp"
            | "temp"
            | "logs"
            | "storybook-static"
            | "test-results"
            | "playwright-report"
            | "blob-report"
            | "next-env.d.ts"
            | ".astro"
            | ".cache"
            | ".coverage"
            | ".ds_store"
            | ".eslintcache"
            | ".nyc_output"
            | ".output"
            | ".source"
            | ".vercel"
            | ".vite"
    ) || matches!(extension, "log" | "pyc" | "tsbuildinfo" | "egg-info")
}

/// Which of the safe ones to delete to get this much back: those that nobody would miss first, and
/// no more than it takes.
pub fn enough(advice: &[Advice], weights: &Weights, wanted: u64) -> Vec<usize> {
    let mut safe: Vec<_> = (0..safe(advice).len()).collect();
    // A few large ones are easier to agree with than many small ones.
    safe.sort_by_cached_key(|&i| (advice[i].back.is_some(), Reverse(weights.alone(i))));
    let mut goes = vec![false; advice.len()];
    let mut chosen = vec![];
    for i in safe {
        if weights.back(|i| goes[i]) >= wanted {
            break;
        }
        goes[i] = true;
        chosen.push(i);
    }
    // The last one can be so large that small ones may stay after all.
    let mut small = chosen.clone();
    small.sort_by_cached_key(|&i| weights.alone(i));
    for i in small {
        goes[i] = false;
        goes[i] = weights.back(|i| goes[i]) < wanted;
    }
    chosen.retain(|&i| goes[i]);
    chosen
}

#[cfg(test)]
mod tests {
    use super::{Verdict::*, *};
    use crate::{
        git::tests::{git, repository},
        scan::scan,
        testing,
    };
    use std::os::unix::fs::PermissionsExt;

    const LARGE: usize = 1_100_000;

    fn write(path: PathBuf, length: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![1; length]).unwrap();
    }

    fn look(root: &Path) -> Listing {
        let index = scan(&[root.to_owned()], None, &Arc::default(), None).unwrap();
        Listing::new(Arc::new(index))
    }

    /// What Strata says about everything in a folder, by path.
    fn judge(root: &Path, busy: Busy) -> HashMap<String, Advice> {
        let listing = look(root);
        let judge = Judge::by(&listing, None, busy, Memory::default());
        let advice = judge.all().into_iter();
        let named = advice.map(|advice| {
            let path = listing.path(advice.id);
            let path = path.strip_prefix(root).unwrap();
            (path.display().to_string(), advice)
        });
        named.collect()
    }

    /// Deletes a checkout, and makes it again the way the advice says.
    fn comes_back(checkout: &Path, advice: &Advice) {
        fs::remove_dir_all(checkout).unwrap();
        let back = advice.back.as_deref().unwrap();
        let made = std::process::Command::new("sh").args(["-c", back]).output();
        assert!(checkout.join("art.bin").exists(), "{back}: {made:?}");
    }

    #[test]
    fn only_calls_what_is_left_behind_safe() {
        let root = testing::folder("advice");
        let [old, new, tool] = ["old", "new", "tool"].map(|name| root.join(name));
        for project in [&old, &new] {
            write(project.join("package.json"), 10);
            write(project.join("bun.lock"), 10);
            write(project.join("node_modules/package/index.js"), LARGE);
        }
        write(tool.join("bin/tool"), 10);
        write(tool.join("lib/node_modules/package/index.js"), LARGE);
        write(root.join("Library/Caches/com.example/data"), LARGE);
        write(root.join("Library/Caches/ms-playwright/browser"), LARGE);
        write(root.join(".codex/sessions/one.jsonl"), LARGE);
        write(root.join(".cache/uv/wheel"), LARGE);
        testing::rest(&root, 60);
        write(new.join("index.js"), 10);

        let found = judge(&root, Busy::default());
        let packages = &found["old/node_modules"];
        assert!(
            packages.verdict == Safe && packages.why.contains("2 months"),
            "{packages:?}"
        );
        assert_eq!(packages.back.as_deref(), Some("bun install"));
        let recent = &found["new/node_modules"];
        assert!(
            recent.verdict == Check && recent.why.contains("today"),
            "{recent:?}"
        );
        assert!(found.keys().all(|path| !path.starts_with("tool")));
        assert_eq!(found["Library/Caches/com.example"].verdict, Safe);
        let browsers = &found["Library/Caches/ms-playwright"];
        assert!(browsers.verdict == Check && browsers.back.is_some());
        let store = &found[".cache/uv"];
        assert!(store.verdict == Check && store.tool == Some("uv cache clean"));
        let conversations = &found[".codex/sessions"];
        assert!(conversations.verdict == OnlyCopy && conversations.why.contains("opened again"));

        // Nothing says which versions to install again.
        fs::remove_file(old.join("bun.lock")).unwrap();
        let found = judge(&root, Busy::default());
        assert_eq!(found["old/node_modules"].verdict, Check);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_unchanged_installer_passes_the_second_check() {
        let root = testing::folder("installer");
        write(root.join("Downloads/App.dmg"), 12_000_000);
        let listing = look(&root);
        let judge = Judge::new(&listing, None);
        let advice = judge.all();
        assert_eq!(advice[0].verdict, Check);
        assert!(judge.doubts(&[&advice[0]]).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn leaves_what_is_in_use_alone() {
        let root = testing::folder("advice-busy");
        write(root.join("site/package-lock.json"), 10);
        write(root.join("site/node_modules/package/index.js"), LARGE);
        write(root.join("Library/Caches/com.example/data"), LARGE);
        testing::rest(&root, 60);
        let busy = |place: &str, name: &str| {
            let mut busy = Busy::default();
            busy.note(name, &root.join(place));
            judge(&root, busy)
        };
        let shell = busy("site", "/bin/zsh");
        assert_eq!(shell["site/node_modules"].verdict, Safe);
        let server = busy("site", "/usr/local/bin/node");
        let packages = &server["site/node_modules"];
        assert_eq!(
            (packages.verdict, &*packages.why),
            (Check, "node is running in this project.")
        );
        // Its own command is still the only one that cleans this.
        write(root.join(".cache/uv/wheel"), LARGE);
        let store = &busy(".cache/uv", "/usr/local/bin/uv")[".cache/uv"];
        assert_eq!((store.verdict, &*store.why), (Check, "uv is using it."));
        assert!(store.tool.is_some());
        let app = "/Applications/Example.app/Contents/MacOS/Example";
        let cache = &busy("Library/Caches/com.example/data", app)["Library/Caches/com.example"];
        assert_eq!(
            (cache.verdict, &*cache.why),
            (Check, "Example is using it.")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn worktrees_are_safe_once_nothing_is_only_there() {
        let root = testing::folder("advice-trees");
        let main = root.join("main");
        repository(&main);
        write(main.join("art.bin"), LARGE);
        write(main.join("vendor/bundle/kept.rb"), LARGE);
        fs::write(main.join(".env"), "KEY=1").unwrap();
        fs::write(main.join(".env.local"), "KEY=3").unwrap();
        fs::write(
            main.join(".gitignore"),
            ".env*\nnode_modules\nout\ntmp\nLogs\nscratch\n",
        )
        .unwrap();
        git(&main, &["add", "."]);
        git(&main, &["commit", "-m", "Art"]);
        let trees = [
            "clean", "same", "secret", "closed", "film", "nested", "changed", "built", "recent",
            "open", "ahead", "merged", "working",
        ];
        for name in trees {
            let tree = root.join(name);
            git(&main, &["worktree", "add", tree.to_str().unwrap()]);
        }
        for name in ["clean", "ahead", "merged"] {
            let commit = ["commit", "--allow-empty", "-m", name];
            git(&root.join(name), &commit);
        }
        git(&main, &["merge", "merged"]);
        let alone = root.join("it's alone");
        let alone = alone.to_str().unwrap();
        git(&main, &["worktree", "add", "--detach", alone]);
        fs::write(root.join("same/.env"), "KEY=1").unwrap();
        fs::write(root.join("secret/.env"), "KEY=2").unwrap();
        fs::write(root.join("closed/.env.local"), "KEY=4").unwrap();
        write(root.join("same/out/app.js"), LARGE);
        write(root.join("same/Logs/one.txt"), LARGE);
        fs::create_dir(root.join("same/scratch")).unwrap();
        write(root.join("film/out/cut.mov"), 12_000_000);
        repository(&root.join("nested/tmp/try"));
        fs::write(root.join("nested/tmp/try/main.js"), "22").unwrap();
        fs::write(root.join("changed/main.js"), "22").unwrap();
        write(root.join("built/node_modules/package/index.js"), LARGE);
        // The lockfile of a workspace is further up.
        write(
            root.join("changed/app/node_modules/package/index.js"),
            LARGE,
        );
        write(root.join("changed/package-lock.json"), 10);
        for name in ["working", "recent"] {
            write(root.join(name).join("node_modules/package/index.js"), LARGE);
        }
        testing::rest(&root, 30);
        testing::rest(&root.join("ahead"), 3);
        testing::rest(&root.join("merged"), 3);
        fs::write(root.join("recent/main.js"), "1").unwrap();
        fs::write(root.join("working/main.js"), "22").unwrap();
        for tree in ["closed", "main"] {
            let secret = root.join(tree).join(".env.local");
            fs::set_permissions(secret, fs::Permissions::from_mode(0o000)).unwrap();
        }

        let mut busy = Busy::default();
        busy.note("/bin/zsh", &root.join("open"));
        let found = judge(&root, busy);
        for (name, verdict, why) in [
            ("clean", Safe, "Everything is committed, and “clean” stays"),
            ("same", Safe, "Everything in it is in “main”."),
            ("built", Safe, "Everything in it is in “main”."),
            ("it's alone", Safe, "Everything in it is in “main”."),
            (
                "merged",
                Safe,
                "Unchanged for 3 days. Everything in it is in “main”.",
            ),
            (
                "ahead",
                Check,
                "You changed it 3 days ago. Everything is committed",
            ),
            ("secret", OnlyCopy, ".env is only here"),
            ("closed", OnlyCopy, ".env.local is only here"),
            ("film", OnlyCopy, "out is only here"),
            ("nested", OnlyCopy, "tmp/try: 1 change isn’t committed."),
            ("changed", OnlyCopy, "2 changes aren’t committed"),
            ("working", OnlyCopy, "1 change isn’t committed"),
            ("recent", Check, "You changed it today"),
            ("open", Check, "A terminal is open in it"),
        ] {
            let tree = &found[name];
            assert!(
                tree.verdict == verdict && tree.why.contains(why),
                "{name}: {tree:?}"
            );
        }
        for name in ["clean", "it's alone"] {
            comes_back(&root.join(name), &found[name]);
        }
        assert_eq!(git::branch(&root.join("clean")).as_deref(), Some("clean"));
        // These go with their worktrees. The others are worth it by themselves.
        assert!(!found.contains_key("built/node_modules"));
        assert!(!found.contains_key("recent/node_modules"));
        assert_eq!(found["changed/app/node_modules"].verdict, Safe);
        assert_eq!(found["working/node_modules"].verdict, Check);
        // Someone put these in Git.
        assert!(found.keys().all(|path| !path.contains("vendor")));
        // Others need this one, and not all of it is on the server.
        assert!(!found.contains_key("main"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn notices_work_in_a_checkout_that_a_tool_made() {
        let root = testing::folder("advice-hidden");
        let (main, library) = (root.join("main"), root.join("library"));
        repository(&main);
        repository(&library);
        fs::write(main.join(".gitignore"), ".build\n.pnpm-store\n").unwrap();
        write(main.join("Package.swift"), 10);
        git(&main, &["add", "."]);
        git(&main, &["commit", "-m", "Swift"]);
        let get = |to: &Path| {
            let server = library.with_extension("server");
            git(
                &root,
                &["clone", server.to_str().unwrap(), to.to_str().unwrap()],
            );
        };
        let place = ".build/checkouts/library";
        let trees = [
            "as made",
            "changed",
            "added",
            "stashed",
            "committed",
            "store",
        ];
        for name in trees {
            let tree = root.join(name);
            git(
                &main,
                &["worktree", "add", "--detach", tree.to_str().unwrap()],
            );
            write(tree.join(".build/debug/app"), LARGE);
            get(&tree.join(place));
        }
        let [made, changed, added, stashed, committed, store] = trees.map(|name| root.join(name));
        write(made.join(place).join("build/library.o"), 10);
        write(made.join(place).join(".done"), 0);
        for work in [&changed, &stashed, &committed] {
            fs::write(work.join(place).join("main.js"), "22").unwrap();
        }
        write(added.join(place).join("fix.js"), 10);
        git(&stashed.join(place), &["stash"]);
        git(&committed.join(place), &["commit", "-am", "Fix"]);
        write(store.join(".pnpm-store/v3/package"), 10);
        // Every project uses these, and tools write down things for themselves there.
        for name in ["one", "two"] {
            get(&root.join(".cache").join(name).join("library"));
            write(
                root.join(".cache").join(name).join("library/notes.json"),
                LARGE,
            );
        }
        fs::write(root.join(".cache/two/library/main.js"), "22").unwrap();
        testing::rest(&root, 30);

        let found = judge(&root, Busy::default());
        for (name, verdict, why) in [
            ("as made", Safe, "Everything in it is in “main”."),
            ("changed", OnlyCopy, "library: 1 change isn’t committed."),
            (
                "changed/.build",
                OnlyCopy,
                "library: 1 change isn’t committed.",
            ),
            ("added", OnlyCopy, "library: 1 change isn’t committed."),
            ("stashed", OnlyCopy, "library: Changes that you stashed"),
            (
                "committed",
                OnlyCopy,
                "library: Commits in it aren’t on any server.",
            ),
            // This keeps what other projects use too.
            (
                "store",
                Check,
                ".pnpm-store: Its own command cleans it. Everything in it is in",
            ),
            (".cache/one", Safe, "makes it again"),
            (".cache/two", OnlyCopy, "library: 1 change isn’t committed."),
        ] {
            let advice = &found[name];
            assert!(
                advice.verdict == verdict && advice.why.contains(why),
                "{name}: {advice:?}"
            );
        }

        // Someone can also start to work there after hearing that it is safe.
        let listing = look(&root);
        let judge = Judge::again(&listing, None);
        let safe = [&made, &root.join(".cache/one")].map(|path| testing::find(&listing, path));
        let safe = safe.map(|id| judge.one(id));
        assert!(judge.doubts(&safe.each_ref()).is_empty());
        fs::write(made.join(place).join("main.js"), "22").unwrap();
        fs::write(root.join(".cache/one/library/main.js"), "22").unwrap();
        let doubts = judge.doubts(&safe.each_ref());
        for advice in &safe {
            let doubt = &doubts[&advice.id];
            assert!(
                doubt.ends_with("library: 1 change isn’t committed."),
                "{doubt}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_checkout_goes_with_everything_that_is_inside_it() {
        let root = testing::folder("advice-within");
        let main = root.join("main");
        repository(&main);
        fs::write(main.join(".gitignore"), "/tmp\n").unwrap();
        write(main.join("art.bin"), LARGE);
        git(&main, &["add", "."]);
        git(&main, &["commit", "-m", "Art"]);
        let (tree, inner) = (root.join("tree"), root.join("tree/tmp/inner"));
        git(&main, &["worktree", "add", tree.to_str().unwrap()]);
        repository(&root.join("library"));
        let server = root.join("library.server");
        git(
            &root,
            &["clone", server.to_str().unwrap(), inner.to_str().unwrap()],
        );
        testing::rest(&root, 30);
        assert_eq!(judge(&root, Busy::default())["tree"].verdict, Safe);
        write(inner.join("main.js"), 10);
        git(&inner, &["commit", "-am", "Second"]);
        git(&inner, &["push"]);
        let recent = &judge(&root, Busy::default())["tree"];
        assert!(
            recent.verdict == Check && recent.why.starts_with("You changed it today."),
            "{recent:?}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn asks_again_when_a_branch_elsewhere_moves() {
        let root = testing::folder("advice-moved");
        let (main, tree, alone) = (root.join("main"), root.join("tree"), root.join("alone"));
        repository(&main);
        write(main.join("art.bin"), LARGE);
        git(&main, &["add", "."]);
        git(&main, &["commit", "-m", "Art"]);
        git(&main, &["worktree", "add", tree.to_str().unwrap()]);
        git(
            &main,
            &["worktree", "add", "--detach", alone.to_str().unwrap()],
        );
        for (tree, name) in [(&tree, "One"), (&alone, "Another")] {
            git(tree, &["commit", "--allow-empty", "-m", name]);
        }
        git(&main, &["merge", "tree"]);
        git(&alone, &["branch", "kept"]);
        testing::rest(&root, 3);
        let listing = look(&root);
        let ids = [&tree, &alone].map(|path| testing::find(&listing, path));
        // Every launch of Strata starts with what it knew before.
        let ask = || {
            let memory = Memory::open("test-advice");
            let judge = Judge::by(&listing, None, Busy::default(), memory);
            ids.map(|id| judge.one(id).verdict)
        };
        assert_eq!(ask(), [Safe, Check]);
        git(&main, &["reset", "--hard", "HEAD~"]);
        git(&main, &["branch", "-D", "kept"]);
        let after = ask();
        Memory::forget("test-advice");
        assert_eq!(after, [Check, OnlyCopy]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn offers_older_ones_of_what_a_project_makes_again_and_again() {
        let root = testing::folder("advice-series");
        repository(&root);
        fs::write(root.join(".gitignore"), "/[ab]*\n").unwrap();
        for number in 1..=8 {
            for (name, file) in [
                ("builds/App-#-Dev", "app"),
                ("builds/#", "app"),
                ("apps/App-#.app", "Contents/MacOS/app"),
                ("again/part-#", "part"),
                ("kept/App-#", "app"),
            ] {
                let folder = root.join(name.replace('#', &format!("1.{number}")));
                write(folder.join(file), 2 * LARGE);
                // The parts of one thing are made together.
                let age = if name.starts_with("again") {
                    9
                } else {
                    10 - number
                };
                testing::rest(&folder, age);
            }
        }
        write(
            root.join("builds/App-1.3-Dev/.codex/sessions/one.jsonl"),
            10,
        );
        testing::rest(&root.join("builds/App-1.3-Dev"), 7);
        write(root.join("builds/App-1.2-Dev/notes"), 10);
        testing::rest(&root.join("builds/App-1.2-Dev"), 8);
        git(&root, &["add", "-f", "builds/App-1.2-Dev/notes"]);
        let mut busy = Busy::default();
        busy.note("/usr/bin/tail", &root.join("builds/App-1.4-Dev/app"));

        let found = judge(&root, busy);
        let mut names: Vec<_> = found.keys().map(String::as_str).collect();
        names.sort_unstable();
        let old = 1..=5;
        let mut expected: Vec<_> = old.clone().map(|n| format!("apps/App-1.{n}.app")).collect();
        expected.extend(old.map(|n| format!("builds/1.{n}")));
        expected.extend(["builds/App-1.1-Dev", "builds/App-1.5-Dev"].map(Into::into));
        assert_eq!(names, expected);
        let app = &found["builds/App-1.5-Dev"];
        assert_eq!(app.verdict, Unknown);
        assert_eq!(app.why, "There are 3 newer ones next to it.");
        assert_eq!(app.series.as_deref(), Some("builds/App-*-Dev"));
        assert_eq!(found["builds/1.1"].series.as_deref(), Some("builds/*"));

        // Asking about one of them says the same.
        let listing = look(&root);
        let judge = Judge::again(&listing, None);
        let one = judge.one(testing::find(&listing, &root.join("builds/App-1.5-Dev")));
        assert_eq!((one.verdict, &one.why), (app.verdict, &app.why));
        assert!(judge.doubts(&[&one]).is_empty());

        // Without the newer ones, it is one that someone may want to keep.
        fs::remove_dir_all(root.join("builds/App-1.8-Dev")).unwrap();
        let doubts = judge.doubts(&[&one]);
        assert_eq!(doubts[&one.id], "Strata doesn’t suggest it any more.");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_series_has_one_name() {
        for (name, expected) in [
            ("Works-104-Dev", "Works-*-Dev"),
            ("v1.2.3", "v*"),
            ("2026-12-01", "*"),
            ("backup 2026_12_01 (2)", "backup * (*)"),
            ("build-3f2a91c", "build-*"),
            ("日本12", "日本*"),
            ("facade", "facade"),
        ] {
            assert_eq!(series(name), expected);
        }
    }

    #[test]
    fn forgotten_repositories_are_worth_a_look_when_a_server_has_them() {
        let root = testing::folder("advice-repositories");
        for name in ["pushed", "ahead", "secret", "recent"] {
            let repo = root.join(name);
            repository(&repo);
            write(repo.join("art.bin"), LARGE);
            git(&repo, &["add", "."]);
            git(&repo, &["commit", "-m", "Art"]);
            if name != "ahead" {
                git(&repo, &["push"]);
            }
        }
        fs::write(root.join("secret/.env"), "KEY=1").unwrap();
        testing::rest(&root, 400);
        fs::write(root.join("recent/main.js"), "1").unwrap();
        let found = judge(&root, Busy::default());
        assert_eq!(found.keys().collect::<Vec<_>>(), ["pushed"]);
        assert_eq!(found["pushed"].verdict, Check);
        comes_back(&root.join("pushed"), &found["pushed"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_folder_is_judged_by_the_worst_thing_in_it() {
        let root = testing::folder("advice-inside");
        for name in ["work/pushed", "work/deep/changed", "work/deep/new"] {
            repository(&root.join(name));
        }
        write(root.join("work/deep/changed/art.bin"), LARGE);
        write(root.join("work/deep/new/notes"), 10);
        write(root.join("home/.codex/sessions/one.jsonl"), 10);
        write(root.join("home/.cache/uv/wheel"), 10);
        write(root.join("letters/one"), LARGE);
        write(root.join("letters/two"), LARGE);
        let listing = look(&root);
        let mut busy = Busy::default();
        busy.note("/usr/bin/tail", &root.join("home/.codex/sessions"));
        busy.note("/usr/bin/tail", &root.join("letters/one"));
        busy.note("/bin/zsh", &root.join("work/pushed"));
        let judge = Judge::by(&listing, None, busy, Memory::default());
        let ids = |names: &[&str]| -> Vec<u32> {
            let find = |name| testing::find(&listing, &root.join(name));
            names.iter().map(find).collect()
        };
        let expected = [
            (
                "work",
                OnlyCopy,
                "deep/changed: 1 change isn’t committed. One more thing in it is nowhere else.",
            ),
            (
                "home",
                OnlyCopy,
                ".codex/sessions: It doesn’t come back. Deleted conversations can’t be opened again.",
            ),
            ("home/.cache", Check, "uv: Its own command cleans it."),
            ("letters", Check, "tail is using it."),
            ("letters/one", Check, "tail is using it."),
            (
                "letters/two",
                Unknown,
                "Only you know whether you still need it.",
            ),
        ];
        let advice = judge.each(&ids(&expected.map(|(name, ..)| name)));
        for ((name, verdict, why), advice) in expected.into_iter().zip(&advice) {
            assert_eq!((advice.verdict, &*advice.why), (verdict, why), "{name}");
        }

        // Someone who gave up these letters doesn't know about what came later.
        let [letters, work] = ids(&["letters", "work"])[..] else {
            unreachable!()
        };
        repository(&root.join("letters"));
        write(root.join("letters/three"), 10);
        fs::rename(root.join("work"), root.join("elsewhere")).unwrap();
        let before = [letters, work].map(|id| Advice::new(id, Unknown, ""));
        let doubts = judge.doubts(&before.each_ref());
        assert_eq!(doubts[&letters], "1 change isn’t committed.");
        assert_eq!(doubts[&work], "It isn’t there any more.");

        // Strata doesn't know what is in the rest of a folder.
        let closed = root.join("home/closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        fs::remove_dir_all(root.join("home/.codex")).unwrap();
        fs::remove_dir_all(root.join("home/.cache")).unwrap();
        let listing = look(&root);
        let home = Judge::again(&listing, None).one(testing::find(&listing, &root.join("home")));
        assert_eq!(home.why, "Strata couldn’t read all of it.");
        fs::remove_dir(closed).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_was_safe_has_to_be_safe_when_it_goes() {
        let root = testing::folder("advice-again");
        for name in ["old", "used"] {
            write(root.join(name).join("Cargo.toml"), 10);
            write(root.join(name).join("target/debug/app"), LARGE);
        }
        testing::rest(&root, 60);
        let listing = look(&root);
        let judge = Judge::new(&listing, None);
        let advice = judge.all();
        assert_eq!([advice[0].verdict, advice[1].verdict], [Safe, Safe]);
        write(root.join("used/src/main.rs"), 10);
        let doubts = judge.doubts(&[&advice[0], &advice[1]]);
        let used = testing::find(&listing, &root.join("used/target"));
        assert_eq!(doubts.len(), 1);
        assert_eq!(doubts[&used], "You worked on this project today.");

        // Someone agreed to lose what a tool made, and not what is in Git.
        repository(&root);
        git(&root, &["add", "-f", "used/target"]);
        let checked = Advice::new(used, Check, &doubts[&used]);
        assert_eq!(judge.doubts(&[&checked])[&used], "Git keeps files in it.");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn knows_the_repository_around_a_scan() {
        let root = testing::folder("advice-below");
        let repo = root.join("repo");
        repository(&repo);
        write(repo.join("bun.lock"), 10);
        let web = repo.join("packages/web");
        write(web.join("vendor/bundle/kept.rb"), LARGE);
        write(web.join(".cache/kept/data"), LARGE);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "Web"]);
        write(web.join("node_modules/package/index.js"), LARGE);
        testing::rest(&repo, 60);
        let found = judge(&web, Busy::default());
        let packages = &found["node_modules"];
        assert_eq!(packages.verdict, Safe, "{packages:?}");
        assert_eq!(packages.back.as_deref(), Some("bun install"));
        // Someone put the others in Git.
        assert_eq!(found.len(), 1);

        let mut busy = Busy::default();
        busy.note("/usr/local/bin/node", &repo.join("packages/server"));
        let found = judge(&web, busy);
        assert_eq!(
            found["node_modules"].why,
            "node is running in this project."
        );
        git(&repo, &["commit", "--allow-empty", "-m", "Elsewhere"]);
        let found = judge(&web, Busy::default());
        assert_eq!(
            found["node_modules"].why,
            "You worked on this project today."
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn picks_what_nobody_would_miss_first() {
        let root = testing::folder("advice-enough");
        write(root.join("site/yarn.lock"), 10);
        write(root.join("site/node_modules/package/index.js"), 3 * LARGE);
        write(root.join("Library/Caches/one/data"), LARGE);
        write(root.join("Library/Caches/two/data"), 2 * LARGE);
        testing::rest(&root, 60);
        let listing = look(&root);
        let judge = Judge::by(&listing, None, Busy::default(), Memory::default());
        let advice = judge.all();
        let paths = advice.iter().map(|advice| listing.path(advice.id));
        let paths: Vec<_> = paths.collect();
        let weights = judge.weigh(&advice, &AtomicU64::default(), &|| false);
        let weights = weights.unwrap();
        let names = |wanted| {
            let chosen = enough(&advice, &weights, wanted).into_iter();
            let names = chosen.map(|i| paths[i].file_name().unwrap().to_str().unwrap());
            names.collect::<Vec<_>>()
        };
        assert_eq!(names(2_000_000), ["two"]);
        assert_eq!(names(3_000_000), ["two", "one"]);
        assert_eq!(names(5_000_000), ["two", "node_modules"]);
        assert_eq!(names(9_000_000), ["two", "one", "node_modules"]);
        fs::remove_dir_all(root).unwrap();
    }
}

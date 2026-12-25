//! What could go, judged the way a careful person would: what each thing is, whether something
//! still needs it, what would be lost with it, and how it comes back.
use crate::{
    busy::Busy,
    git::{self, State},
    index::{Index, LISTED},
    known::{Back, Known, What},
    mac,
    memory::Memory,
    text::{days_ago, place, span, unix_now, when},
    weigh::{Weights, weigh},
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    sync::{LazyLock, atomic::AtomicU64},
};

/// Days without a change before what a project's tools made counts as left behind.
const RESTING: u32 = 14;
/// The same for a worktree. Git makes it again in seconds.
const TREE_RESTING: u32 = 7;
/// The same for a repository that is on a server too.
const FORGOTTEN: u32 = 180;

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
}

impl Advice {
    pub fn new(id: u32, verdict: Verdict, why: &str) -> Self {
        Self {
            id,
            verdict,
            why: why.into(),
            back: None,
            tool: None,
        }
    }
}

/// The ones that are safe, which always come first.
pub fn safe(advice: &[Advice]) -> &[Advice] {
    let count = advice.partition_point(|advice| advice.verdict == Verdict::Safe);
    &advice[..count]
}

/// What a judgement goes by.
pub struct Judge<'index> {
    index: &'index Index,
    pub busy: Busy,
    /// What Git said about checkouts that haven't changed since, for example.
    memory: Memory,
    before: Option<u32>,
}

/// What Git says about a checkout.
#[derive(Default, Serialize, Deserialize)]
struct Checked {
    /// Something that nothing else has.
    lost: Option<String>,
    branch: Option<String>,
    /// Where a repository can be cloned from again.
    remote: Option<String>,
}

impl<'index> Judge<'index> {
    /// Judges by what is running now. Things count as left behind when they haven't changed since
    /// `before`. Without a time, that depends on what they are.
    pub fn new(index: &'index Index, before: Option<u32>) -> Self {
        Self {
            index,
            busy: Busy::now(),
            memory: Memory::open("judged"),
            before,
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
            let project = &index.projects[&id];
            worth(id) && (project.worktree || self.rested(project.changed, FORGOTTEN))
        };
        let checkouts = index.projects.keys().copied();
        let checkouts: Vec<_> = checkouts.filter(|&id| candidate(id)).collect();
        let checkouts = checkouts.into_par_iter().map(|id| self.checkout(id));
        let offered = |advice: &Advice| {
            index[advice.id].what == What::WORKTREE || advice.verdict == Verdict::Check
        };
        let mut advice: Vec<_> = checkouts.filter(offered).collect();

        // What is in a worktree goes with it, or needs a better reason than the worktree.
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
        let known = ids.iter().copied().filter(|&id| {
            let known = index[id].what.known();
            known.is_some_and(|known| known.project)
        });
        let kept = self.kept(&known.collect::<Vec<_>>());
        let rest = ids.par_iter().filter(|id| !kept.contains(id));
        let rest: Vec<_> = rest
            .map(|&id| self.made(id))
            .filter(|advice| advice.verdict == Verdict::Safe || tree(advice.id).is_none())
            .collect();
        advice.extend(rest);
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
        let about = |&id: &u32| {
            let node = &self.index[id];
            (node.inode, node.changed, node.bytes, node.amount)
        };
        let about: Vec<_> = ids.iter().map(about).collect();
        // Files elsewhere can start or stop sharing their space at any time.
        let today = unix_now() / 86_400;
        let question = format!("weights {today} {about:?}");
        let paths: Vec<_> = ids.iter().map(|&id| self.index.path(id)).collect();
        let memory = &self.memory;
        memory.ask(question, || weigh(&paths, seen, stop))
    }

    /// Why more speaks against some of these than before, looking at everything again. A program
    /// may have started, or someone may have changed something.
    pub fn doubts(&self, advice: &[&Advice]) -> HashMap<u32, String> {
        let now = Judge {
            index: self.index,
            busy: Busy::now(),
            memory: Memory::default(),
            before: self.before,
        };
        let doubt = |advice: &&Advice| {
            let again = now.one(advice.id);
            (again.verdict > advice.verdict).then_some((again.id, again.why))
        };
        POOL.install(|| advice.par_iter().filter_map(doubt).collect())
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
        let node = &self.index[id];
        let someones = "Only you know whether you still need it.";
        if !node.dir() {
            let advice = file(id, &self.index.path(id), &self.busy);
            return advice.unwrap_or_else(|| Advice::new(id, Verdict::Unknown, someones));
        }
        if node.what.checkout() {
            return self.checkout(id);
        }
        if node.plain()
            && let Some(advice) = self.inside(id)
        {
            return advice;
        }
        let why = match node.what.known() {
            Some(known) if known.back == Back::Each => {
                "It holds separate things, so look at them one by one."
            }
            Some(known) if known.back == Back::Keep && !known.note.is_empty() => known.note,
            known if known.is_none_or(|known| known.project) && !self.kept(&[id]).is_empty() => {
                "Git keeps files in it."
            }
            Some(known) if known.back != Back::Keep => return self.made(id),
            _ => someones,
        };
        Advice::new(id, Verdict::Unknown, why)
    }

    /// What speaks most against losing everything in a folder, if Strata knows of anything.
    fn inside(&self, folder: u32) -> Option<Advice> {
        let path = self.index.path(folder);
        let mut found = vec![];
        let mut pending = vec![folder];
        while let Some(id) = pending.pop() {
            for id in self.index[id].children() {
                let node = &self.index[id];
                let back = node.what.known().map(|known| known.back);
                if node.what.checkout() || matches!(back, Some(Back::Never | Back::Tool(_))) {
                    found.push(id);
                } else if node.plain() {
                    pending.push(id);
                }
            }
        }
        let found: Vec<_> = POOL.install(|| found.into_par_iter().map(|id| self.one(id)).collect());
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
        let program = self.busy.who(&path).filter(|program| !program.shell);
        let why = match program {
            Some(program) => program.using(),
            None => about(found.iter().find(|advice| advice.tool.is_some())?),
        };
        Some(Advice::new(folder, Verdict::Check, &why))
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

    fn rested(&self, changed: u32, usual: u32) -> bool {
        changed != 0 && changed < self.before.unwrap_or_else(|| days_ago(usual))
    }

    fn checkout(&self, id: u32) -> Advice {
        let path = self.index.path(id);
        let checked = self.checked(id, &path);
        if let Some(lost) = &checked.lost {
            return Advice::new(id, Verdict::OnlyCopy, lost);
        }
        let project = &self.index.projects[&id];
        let (usual, kept, back) = if project.worktree {
            let kept = match &checked.branch {
                Some(branch) => format!("“{branch}” stays in the repository"),
                None => "other branches have its last commit".into(),
            };
            let start = checked.branch.as_deref().unwrap_or("--detach");
            let back = format!("git worktree add {} {start}", place(&path));
            let kept = format!("Everything is committed, and {kept}.");
            (TREE_RESTING, kept, Some(back))
        } else {
            let back = checked.remote.map(|remote| format!("git clone {remote}"));
            (FORGOTTEN, "All of it is pushed.".into(), back)
        };
        let rested = self.rested(project.changed, usual);
        let who = self.busy.who(&path);
        let since = match who {
            Some(program) if program.shell => "A terminal is open in it.".into(),
            Some(program) => program.using(),
            None if rested => format!("Unchanged for {}.", span(project.changed)),
            None => format!("You changed it {}.", when(project.changed)),
        };
        let verdict = match who {
            None if rested && project.worktree => Verdict::Safe,
            _ => Verdict::Check,
        };
        Advice {
            back,
            ..Advice::new(id, verdict, &format!("{since} {kept}"))
        }
    }

    fn checked(&self, id: u32, path: &Path) -> Checked {
        let node = &self.index[id];
        let files = (node.inode, node.changed, node.bytes, node.amount);
        // This changes with anything that Git would answer differently about.
        let question = format!("{} {files:?} {:?}", path.display(), git::stamp(path));
        let mut problem = None;
        let checked = self.memory.ask(question, || {
            let state = git::state(path).map_err(|reason| problem = Some(format!("{reason}.")));
            let state = state.ok()?;
            let remote = || git::remote(path);
            let remote = (node.what == What::REPOSITORY).then(remote).flatten();
            Some(Checked {
                lost: self.lost(id, path, &state, remote.is_some()),
                branch: state.branch,
                remote,
            })
        });
        checked.unwrap_or_else(|| Checked {
            lost: problem,
            ..Default::default()
        })
    }

    /// What nothing but this checkout has.
    fn lost(&self, id: u32, path: &Path, state: &State, remote: bool) -> Option<String> {
        let not = |count: u64, what: &str, how: &str| {
            let (s, are) = if count == 1 {
                ("", "isn’t")
            } else {
                ("s", "aren’t")
            };
            Some(format!("{count} {what}{s} {are} {how}."))
        };
        let changes = state.changed + state.untracked;
        if changes > 0 {
            return not(changes, "change", "committed");
        }
        let worktree = self.index[id].what == What::WORKTREE;
        if !worktree {
            match git::unpushed(path) {
                _ if state.empty => return Some("Nothing in it was ever committed.".into()),
                _ if !remote => return Some("It isn’t on any server.".into()),
                None => return Some("Git couldn’t check it.".into()),
                Some(0) => {}
                Some(count) => return not(count, "commit", "pushed"),
            }
            if state.stashed > 0 {
                return Some("Changes that you stashed are only here.".into());
            }
            if git::has_worktrees(path) {
                return Some("Its worktrees need it.".into());
            }
        }
        if !state.kept {
            return Some("Its last commit isn’t on any branch.".into());
        }
        let main = worktree.then(|| git::main_checkout(path)).flatten();
        let only = self.only_here(id, path, main.as_deref(), &state.ignored);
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
        let same = |file: &Path| {
            let here = path.join(file);
            let Ok(info) = here.symlink_metadata() else {
                return true;
            };
            info.is_symlink()
                || info.is_file()
                    && info.len() < 1 << 20
                    && main.is_some_and(|main| {
                        let there = main.join(file).symlink_metadata();
                        there.is_ok_and(|there| there.is_file() && there.len() == info.len())
                            && fs::read(main.join(file)).ok() == fs::read(&here).ok()
                    })
        };
        let made = |file: &Path| {
            let mut folder = id;
            for part in file {
                let mut inside = self.index[folder].children();
                let next = inside.find(|&id| self.index[id].dir() && self.index.name(id) == part);
                let Some(next) = next else { return false };
                folder = next;
                let known = self.index[folder].what.known();
                if known.is_some_and(|known| !matches!(known.back, Back::Keep | Back::Never)) {
                    return true;
                }
            }
            false
        };
        let ignored = ignored.iter().map(PathBuf::as_path);
        ignored
            .filter(|file| !output(file) && !made(file) && !same(file))
            .collect()
    }

    /// Folders with files that Git keeps, or might. They are more than what a tool made.
    fn kept(&self, ids: &[u32]) -> HashSet<u32> {
        let mut checkouts: HashMap<u32, Vec<u32>> = HashMap::new();
        for &id in ids {
            if let Some(checkout) = self.around(id) {
                checkouts.entry(checkout).or_default().push(id);
            }
        }
        let kept = checkouts.into_par_iter().flat_map_iter(|(checkout, ids)| {
            let paths: Vec<_> = ids.iter().map(|&id| self.index.path(id)).collect();
            let checkout = self.index.path(checkout);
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

    /// The checkout that something is in.
    pub fn around(&self, mut id: u32) -> Option<u32> {
        while self.index[id].parent != id {
            id = self.index[id].parent;
            if self.index[id].what.checkout() {
                return Some(id);
            }
        }
        None
    }

    /// Something that a tool made.
    fn made(&self, id: u32) -> Advice {
        let known = self.index[id].what.known().expect("something known");
        let mut advice = Advice::new(id, Verdict::Check, "");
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
            Back::Download => (Safe, "It downloads again when something needs it.".into()),
            Back::Run(command) => {
                advice.back = Some(command.into());
                let why = "What uses it stops working until you get it again.";
                (Check, why.into())
            }
            Back::Tool(command) => {
                advice.tool = Some(command);
                let why = "Its own command cleans it without breaking anything.";
                (Check, why.into())
            }
            _ => return irreplaceable(id, known),
        };
        advice.verdict = verdict;
        advice.why = match (who, known.note) {
            (Some(_), _) | (_, "") => why,
            // A note says more than what goes for everything like it.
            (None, note) if verdict == Safe => note.into(),
            (None, note) => format!("{why} {note}"),
        };
        advice
    }

    fn part_of_project(&self, advice: &mut Advice, back: Back) {
        let id = advice.id;
        let path = self.index.path(id);
        let around = self.around(id).unwrap_or(self.index[id].parent);
        let project = self.index.path(around);
        let used = self.busy.who(&project).filter(|program| !program.shell);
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
        let newest = match self.index.projects.get(&around) {
            Some(project) => project.changed,
            None => self.index.project(around).changed,
        };
        let changed = newest.max(self.index[id].changed);
        let rested = self.rested(changed, RESTING);
        if used.is_none() && listed && rested {
            advice.verdict = Verdict::Safe;
        }
        advice.why = if let Some(program) = used {
            format!("{} is running in this project.", program.name)
        } else if !listed {
            "No lockfile says which versions to install again.".into()
        } else if rested {
            format!("Nothing in this project changed for {}.", span(changed))
        } else {
            format!("You worked on this project {}.", when(changed))
        };
    }

    fn installers(&self) -> impl Iterator<Item = Advice> {
        let found = self.index.large.iter().copied();
        found.filter_map(|id| installer(id, &self.index.path(id)))
    }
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
    let downloaded = installs(path).then(|| mac::added(path).unwrap_or(0))?;
    let why = format!("You downloaded it {}.", when(downloaded));
    Some(Advice::new(id, Verdict::Check, &why))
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

/// Whether tools use this name for what they make, when Git ignores it too.
fn output(path: &Path) -> bool {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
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
            | ".DS_Store"
            | ".eslintcache"
            | ".nyc_output"
            | ".output"
            | ".source"
            | ".vercel"
            | ".vite"
    ) || matches!(extension, "log" | "pyc" | "tsbuildinfo" | "egg-info")
}

/// Which of the safe ones to delete to get this much back: those that nobody would miss first.
pub fn enough(advice: &[Advice], weights: &Weights, wanted: u64) -> Vec<usize> {
    let mut safe: Vec<_> = (0..safe(advice).len()).collect();
    // A few large ones are easier to agree with than many small ones.
    safe.sort_by_cached_key(|&i| (advice[i].back.is_some(), Reverse(weights.alone(i))));
    let mut chosen = vec![];
    for i in safe {
        if weights.back(|i| chosen.contains(&i)) >= wanted {
            break;
        }
        chosen.push(i);
    }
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
    use std::sync::Arc;

    const LARGE: usize = 1_100_000;

    fn write(path: PathBuf, length: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![1; length]).unwrap();
    }

    /// What Strata says about everything in a folder, by path.
    fn judge(root: &Path, busy: Busy) -> HashMap<String, Advice> {
        let index = scan(&[root.to_owned()], None, &Arc::default(), None).unwrap();
        let judge = Judge {
            index: &index,
            busy,
            memory: Memory::default(),
            before: None,
        };
        let advice = judge.all().into_iter();
        let named = advice.map(|advice| {
            let path = index.path(advice.id);
            let path = path.strip_prefix(root).unwrap();
            (path.display().to_string(), advice)
        });
        named.collect()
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
        let index = scan(std::slice::from_ref(&root), None, &Arc::default(), None).unwrap();
        let judge = Judge::new(&index, None);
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
        git(&main, &["add", "."]);
        git(&main, &["commit", "-m", "Art"]);
        let trees = [
            "clean", "same", "secret", "changed", "built", "recent", "open",
        ];
        for name in trees {
            let tree = root.join(name);
            git(&main, &["worktree", "add", tree.to_str().unwrap()]);
        }
        fs::write(root.join("same/.env"), "KEY=1").unwrap();
        fs::write(root.join("secret/.env"), "KEY=2").unwrap();
        fs::write(root.join("changed/main.js"), "22").unwrap();
        write(root.join("built/node_modules/package/index.js"), LARGE);
        // The lockfile of a workspace is further up.
        write(
            root.join("changed/app/node_modules/package/index.js"),
            LARGE,
        );
        write(root.join("changed/package-lock.json"), 10);
        testing::rest(&root, 30);
        fs::write(root.join("recent/main.js"), "1").unwrap();

        let mut busy = Busy::default();
        busy.note("/bin/zsh", &root.join("open"));
        let found = judge(&root, busy);
        for (name, verdict, why) in [
            ("clean", Safe, "Everything is committed, and “clean” stays"),
            ("same", Safe, "Everything is committed"),
            ("built", Safe, "Everything is committed"),
            ("secret", OnlyCopy, ".env is only here"),
            ("changed", OnlyCopy, "2 changes aren’t committed"),
            ("recent", Check, "You changed it today"),
            ("open", Check, "A terminal is open in it"),
        ] {
            let tree = &found[name];
            assert!(
                tree.verdict == verdict && tree.why.contains(why),
                "{name}: {tree:?}"
            );
        }
        assert!(
            found["clean"]
                .back
                .as_deref()
                .unwrap()
                .ends_with("clean clean")
        );
        // This goes with its worktree. The other one is worth it by itself.
        assert!(!found.contains_key("built/node_modules"));
        assert_eq!(found["changed/app/node_modules"].verdict, Safe);
        // Someone put these in Git.
        assert!(found.keys().all(|path| !path.contains("vendor")));
        // Others need this one, and not all of it is on the server.
        assert!(!found.contains_key("main"));
        fs::remove_dir_all(root).unwrap();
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
        let pushed = &found["pushed"];
        assert!(
            pushed.verdict == Check && pushed.back.as_deref().unwrap().starts_with("git clone ")
        );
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
        let index = scan(std::slice::from_ref(&root), None, &Arc::default(), None).unwrap();
        let mut busy = Busy::default();
        busy.note("/usr/bin/tail", &root.join("home/.codex/sessions"));
        busy.note("/usr/bin/tail", &root.join("letters/one"));
        busy.note("/bin/zsh", &root.join("work/pushed"));
        let judge = Judge {
            index: &index,
            busy,
            memory: Memory::default(),
            before: None,
        };
        let ids = |names: &[&str]| -> Vec<u32> {
            let find = |name| testing::find(&index, &root.join(name));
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
            (
                "home/.cache",
                Check,
                "uv: Its own command cleans it without breaking anything.",
            ),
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

        // Someone who gave up these letters may not know about what came later.
        repository(&root.join("letters"));
        write(root.join("letters/three"), 10);
        let index = scan(std::slice::from_ref(&root), None, &Arc::default(), None).unwrap();
        let judge = Judge::new(&index, None);
        let letters = testing::find(&index, &root.join("letters"));
        let before = Advice::new(letters, Unknown, "");
        let doubts = judge.doubts(&[&before]);
        assert_eq!(doubts[&letters], "1 change isn’t committed.");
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
        let index = scan(std::slice::from_ref(&root), None, &Arc::default(), None).unwrap();
        let judge = Judge {
            index: &index,
            busy: Busy::default(),
            memory: Memory::default(),
            before: None,
        };
        let advice = judge.all();
        let paths: Vec<_> = advice.iter().map(|advice| index.path(advice.id)).collect();
        let weights = judge.weigh(&advice, &AtomicU64::default(), &|| false);
        let weights = weights.unwrap();
        let names = |wanted| {
            let chosen = enough(&advice, &weights, wanted).into_iter();
            let names = chosen.map(|i| paths[i].file_name().unwrap().to_str().unwrap());
            names.collect::<Vec<_>>()
        };
        assert_eq!(names(2_000_000), ["two"]);
        assert_eq!(names(3_000_000), ["two", "one"]);
        assert_eq!(names(9_000_000), ["two", "one", "node_modules"]);
        fs::remove_dir_all(root).unwrap();
    }
}

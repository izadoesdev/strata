//! What could go, judged the way a careful person would: what each thing is, whether something
//! still needs it, what would be lost with it, and how it comes back.
use crate::{
    busy::Busy,
    git::{self, State},
    index::{Index, LISTED},
    known::{Back, What},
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
    time::Instant,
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

/// Whether something can go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Nothing needs it, and nothing is lost.
    Safe,
    /// Nothing is lost, but someone or something may still need it.
    Check,
    /// Something in it is nowhere else.
    OnlyCopy,
}

/// What Strata thinks of something that takes space.
#[derive(Clone, Debug)]
pub struct Advice {
    pub id: u32,
    /// What it is.
    pub name: &'static str,
    pub verdict: Verdict,
    /// Why, or why not.
    pub why: String,
    /// The command that makes it again, when it takes one.
    pub back: Option<String>,
    /// The command to clean it with, when that is better than moving it to the Trash.
    pub tool: Option<&'static str>,
}

/// The ones that are safe, which always come first.
pub fn safe(advice: &[Advice]) -> impl Iterator<Item = &Advice> {
    let safe = |advice: &&Advice| advice.verdict == Verdict::Safe;
    advice.iter().take_while(safe)
}

/// What a judgement goes by.
pub struct Judge<'index> {
    index: &'index Index,
    busy: Busy,
    /// What Git said about checkouts that haven't changed since, for example.
    memory: Memory,
    before: Option<u32>,
}

/// What Git says about a checkout.
#[derive(Serialize, Deserialize)]
struct Checked {
    /// Something that nothing else has.
    lost: Option<String>,
    branch: Option<String>,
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
        let checkouts: Vec<_> = index.projects.keys().copied().collect();
        let mut advice: Vec<_> = checkouts
            .into_par_iter()
            .filter(|&id| worth(id))
            .filter_map(|id| self.checkout(id))
            .collect();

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
        let kept = self.kept(&ids);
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

    /// How much comes back for any choice from what is safe, which are the first of these. That
    /// can take a while, but only once a day. `None` when it takes longer than until then.
    pub fn weigh(
        &self,
        advice: &[Advice],
        seen: &AtomicU64,
        until: Option<Instant>,
    ) -> Option<Weights> {
        let ids: Vec<_> = safe(advice).map(|advice| advice.id).collect();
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
        memory.ask(question, || weigh(&paths, seen, until))
    }

    /// Why some of these aren't safe any more, looking at everything again. A program may have
    /// started, or someone may have changed something.
    pub fn doubts(&self, advice: &[&Advice]) -> HashMap<u32, String> {
        let now = Judge {
            index: self.index,
            busy: Busy::now(),
            memory: Memory::default(),
            before: self.before,
        };
        let doubt = |advice: &&&Advice| {
            let again = now.one(advice.id);
            let safe = again
                .as_ref()
                .is_some_and(|again| again.verdict == Verdict::Safe);
            let why =
                again.map_or_else(|| "It is part of a project now.".into(), |again| again.why);
            (!safe).then_some((advice.id, why))
        };
        let safe = advice
            .iter()
            .filter(|advice| advice.verdict == Verdict::Safe);
        let safe: Vec<_> = safe.collect();
        POOL.install(|| safe.par_iter().filter_map(doubt).collect())
    }

    /// Everything there is to say about one thing. `None` when it is someone's own.
    pub fn one(&self, id: u32) -> Option<Advice> {
        if self.index[id].what.checkout() {
            return self.checkout(id);
        }
        let known = self.index[id].what.known()?;
        let can_go = !matches!(known.back, Back::Keep | Back::Each);
        (can_go && self.kept(&[id]).is_empty()).then(|| self.made(id))
    }

    fn advice(&self, id: u32, name: &'static str) -> Advice {
        Advice {
            id,
            name,
            verdict: Verdict::Check,
            why: String::new(),
            back: None,
            tool: None,
        }
    }

    fn rested(&self, changed: u32, usual: u32) -> bool {
        changed != 0 && changed < self.before.unwrap_or_else(|| days_ago(usual))
    }

    fn checkout(&self, id: u32) -> Option<Advice> {
        let project = self.index.projects.get(&id)?;
        let path = self.index.path(id);
        if !project.worktree {
            return self.repository(id, &path, project.changed);
        }
        let mut advice = self.advice(id, "Git worktree");
        if let Some(program) = self.busy.who(&path) {
            advice.why = if program.shell {
                "A terminal is open in it.".into()
            } else {
                format!("{} is using it.", program.name)
            };
            return Some(advice);
        }
        let checked = self.checked(id, &path);
        if let Some(lost) = checked.lost {
            advice.verdict = Verdict::OnlyCopy;
            advice.why = lost;
            return Some(advice);
        }
        let commit = match &checked.branch {
            Some(branch) => format!("“{branch}” stays in the repository"),
            None => "other branches have its last commit".into(),
        };
        let start = checked.branch.as_deref().unwrap_or("--detach");
        advice.back = Some(format!("git worktree add {} {start}", place(&path)));
        let since = if self.rested(project.changed, TREE_RESTING) {
            advice.verdict = Verdict::Safe;
            format!("Unchanged for {}.", span(project.changed))
        } else {
            format!("You changed it {}.", when(project.changed))
        };
        advice.why = format!("{since} Everything is committed, and {commit}.");
        Some(advice)
    }

    fn checked(&self, id: u32, path: &Path) -> Checked {
        let mut problem = None;
        let question = self.question("checkout", id, path);
        let checked = self.memory.ask(question, || match git::state(path) {
            Ok(state) => Some(Checked {
                lost: self.lost(id, path, &state),
                branch: state.branch,
            }),
            Err(reason) => {
                problem = Some(format!("{reason}."));
                None
            }
        });
        checked.unwrap_or_else(|| Checked {
            lost: problem,
            branch: None,
        })
    }

    /// Changes with anything that Git would answer differently about.
    fn question(&self, about: &str, id: u32, path: &Path) -> String {
        let node = &self.index[id];
        let files = (node.inode, node.changed, node.bytes, node.amount);
        format!(
            "{about} {} {files:?} {:?}",
            path.display(),
            git::stamp(path)
        )
    }

    /// What nothing but this checkout has.
    fn lost(&self, id: u32, path: &Path, state: &State) -> Option<String> {
        let changes = state.changed + state.untracked;
        if changes > 0 {
            let (s, are) = if changes == 1 {
                ("", "isn’t")
            } else {
                ("s", "aren’t")
            };
            return Some(format!("{changes} change{s} {are} committed."));
        }
        if !state.kept {
            return Some("Its last commit isn’t on any branch.".into());
        }
        let worktree = self.index[id].what == What::WORKTREE;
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

    /// A repository that nobody has touched for a long time, and that is on a server as it is.
    fn repository(&self, id: u32, path: &Path, changed: u32) -> Option<Advice> {
        if !self.rested(changed, FORGOTTEN) || self.busy.who(path).is_some() {
            return None;
        }
        let question = self.question("repository", id, path);
        let remote: Option<Option<String>> = self.memory.ask(question, || {
            let state = git::state(path).ok()?;
            let elsewhere = !state.empty
                && state.stashed == 0
                && !git::has_worktrees(path)
                && self.lost(id, path, &state).is_none()
                && git::unpushed(path) == Some(0);
            Some(git::remote(path).filter(|_| elsewhere))
        });
        let remote = remote.flatten()?;
        let mut advice = self.advice(id, "Git repository");
        advice.why = format!("Unchanged for {}, and all of it is pushed.", span(changed));
        advice.back = Some(format!("git clone {remote}"));
        Some(advice)
    }

    /// Folders with files that Git keeps, or might. They are more than what a tool made.
    fn kept(&self, ids: &[u32]) -> HashSet<u32> {
        let mut checkouts: HashMap<u32, Vec<u32>> = HashMap::new();
        for &id in ids {
            let project = self.index[id]
                .what
                .known()
                .is_some_and(|known| known.project);
            if let Some(checkout) = self.around(id).filter(|_| project) {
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
    fn around(&self, mut id: u32) -> Option<u32> {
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
        let mut advice = self.advice(id, known.name);
        if known.project {
            self.part_of_project(&mut advice, known.back);
            return advice;
        }
        use Verdict::*;
        let who = self.busy.who(&self.index.path(id));
        let (verdict, why) = match known.back {
            _ if let Some(program) = who => (Check, format!("{} is using it.", program.name)),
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
            _ => (OnlyCopy, "It doesn’t come back.".into()),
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

    /// Disk images and packages that someone downloaded to install something.
    fn installers(&self) -> Vec<Advice> {
        let installer = |&id: &u32| {
            let extension = Path::new(self.index.name(id)).extension();
            let extension = extension.and_then(OsStr::to_str).unwrap_or_default();
            matches!(extension, "dmg" | "pkg" | "xip")
                && self.index.name(self.index[id].parent) == "Downloads"
        };
        let found = self.index.large.iter().copied().filter(installer);
        found
            .map(|id| Advice {
                why: format!("You downloaded it {}.", when(self.index[id].created)),
                ..self.advice(id, "Installer")
            })
            .collect()
    }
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
    let mut safe: Vec<_> = (0..safe(advice).count()).collect();
    // A few large ones are easier to agree with than many small ones.
    safe.sort_by_key(|&i| (advice[i].back.is_some(), Reverse(weights.alone(i))));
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
    fn picks_what_nobody_would_miss_first() {
        let root = testing::folder("advice-enough");
        write(root.join("site/yarn.lock"), 10);
        write(root.join("site/node_modules/package/index.js"), 3 * LARGE);
        write(root.join("Library/Caches/one/data"), LARGE);
        write(root.join("Library/Caches/two/data"), 2 * LARGE);
        testing::rest(&root, 60);
        let index = scan(&[root.clone()], None, &Arc::default(), None).unwrap();
        let judge = Judge {
            index: &index,
            busy: Busy::default(),
            memory: Memory::default(),
            before: None,
        };
        let advice = judge.all();
        let paths: Vec<_> = advice.iter().map(|advice| index.path(advice.id)).collect();
        let weights = judge.weigh(&advice, &AtomicU64::default(), None).unwrap();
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

//! What Git knows about a checkout, and whether anything in it would be lost. This only reads, and
//! never runs a program that a repository names.
use smol::process::{Command, Stdio};
use std::{
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

/// Nobody waits longer than this for one checkout.
const PATIENCE: Duration = Duration::from_secs(20);
/// Git can take attributes from here instead of from the files in a checkout, where they could
/// name programs to run. This is a folder without anything in it.
const NO_ATTRIBUTES: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// The first version that can, and that never downloads what a partial clone left out.
const CAREFUL: Version = (2, 45);
/// Git makes this for a worktree that should stay.
const LOCKED: &str = "locked";
/// Branches where people bring their work together, the usual one first.
const MAIN: [&str; 6] = ["main", "master", "develop", "dev", "staging", "trunk"];

type Version = (u32, u32);

/// What a checkout holds that isn't anywhere else.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub branch: Option<String>,
    /// The last commit.
    pub commit: String,
    /// Files that were changed, added or deleted since the last commit.
    pub changed: u64,
    /// Files and folders that Git was never told about.
    pub untracked: Vec<PathBuf>,
    /// Files and folders that Git was told to leave alone.
    pub ignored: Vec<PathBuf>,
    /// Changes that were put aside. All checkouts of a repository share them.
    pub stashed: u64,
    /// Whether the last commit is on a branch or a tag, so that it outlives this checkout.
    pub kept: bool,
    /// Nothing was ever committed here.
    pub empty: bool,
    /// Other repositories belong to it, and nothing here says what is in those.
    pub submodules: bool,
}

/// Looks at a repository or a worktree. The reason when that isn't possible is for people.
pub fn state(folder: &Path) -> Result<State, &'static str> {
    if GIT.as_ref().is_none_or(|&(_, version)| version < CAREFUL) {
        return Err("Strata needs Git 2.45 or later to check it for unsaved work");
    }
    let admin = admin(folder).ok_or("Its repository is gone, so this is the only copy")?;
    if admin.join(LOCKED).exists() {
        return Err("Someone locked it in Git");
    }
    let half_done = [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "BISECT_LOG",
    ];
    if half_done.iter().any(|name| admin.join(name).exists()) {
        return Err("A merge or rebase isn’t finished");
    }
    let unclear = "Git couldn’t check it";
    // This file is read whatever Git is told.
    if shared(&admin).join("info/attributes").exists() {
        return Err(unclear);
    }
    let status = run(
        folder,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--show-stash",
            "--ignored=matching",
            "--untracked-files=normal",
            "--ignore-submodules=dirty",
            "--no-renames",
            "-z",
        ],
    );
    let mut state = parse(&status.ok_or(unclear)?);
    let files = run(folder, &["ls-files", "-v", "--stage", "-z"]).ok_or(unclear)?;
    let mut files = files.split(|&byte| byte == 0);
    if files.clone().any(|file| overlooked(folder, file)) {
        return Err("Git was told to overlook changes in some of its files");
    }
    state.submodules = files.any(|file| file.get(2..).is_some_and(|of| of.starts_with(b"160000")));
    if !state.empty {
        let elsewhere = ["HEAD", "--not", "--branches", "--tags", "--remotes"];
        state.kept = state.branch.is_some() || count(folder, &elsewhere) == Some(0);
    }
    Ok(state)
}

/// Whether the status leaves out what changed in this file.
fn overlooked(folder: &Path, file: &[u8]) -> bool {
    let told = |&how: &u8| how == b'S' || how.is_ascii_lowercase();
    let Some(tab) = file.iter().position(|&byte| byte == b'\t') else {
        return false;
    };
    let name = OsStr::from_bytes(&file[tab + 1..]);
    file.first().is_some_and(told) && folder.join(name).symlink_metadata().is_ok()
}

/// Commits on any branch or tag that no server has.
pub fn unpushed(folder: &Path) -> Option<u64> {
    count(folder, &["--branches", "--tags", "--not", "--remotes"])
}

/// Whether someone committed something here that no server has. A checkout that a tool made can be
/// at such a commit too, but Git writes down that it only went there.
pub fn authored(folder: &Path) -> bool {
    let log = admin(folder).and_then(|admin| fs::read(admin.join("logs/HEAD")).ok());
    let log = log.unwrap_or_default();
    let log = String::from_utf8_lossy(&log);
    let went = |how: &str| {
        let ways = ["clone:", "checkout:", "reset:"];
        how.is_empty()
            || how.ends_with("Fast-forward")
            || ways.iter().any(|way| how.starts_with(way))
    };
    let steps = log.lines().filter_map(|line| line.split_once('\t'));
    let made = steps.filter(|(_, how)| !went(how));
    let made: Vec<_> = made.filter_map(|(ids, _)| ids.split(' ').nth(1)).collect();
    let only_here = |commits: &[&str]| {
        let elsewhere = &["--not", "--remotes", "--tags"][..];
        count(folder, &[commits, elsewhere].concat()) != Some(0)
    };
    // Some tools don't say what the server has, and then no commit seems to be there.
    let server = || run(folder, &["for-each-ref", "--count=1", "refs/remotes"]);
    !made.is_empty() && only_here(&made)
        || server().is_none_or(|any| !any.is_empty()) && only_here(&["--branches"])
}

/// The branches where people bring their work together, on the server and here.
fn gathering() -> impl Iterator<Item = String> {
    let server = MAIN.iter().chain(&["HEAD"]);
    let server = server.map(|name| format!("refs/remotes/origin/{name}"));
    server.chain(MAIN.iter().map(|name| format!("refs/heads/{name}")))
}

/// The branch where people bring their work together, if it has everything that is committed here.
pub fn merged(folder: &Path) -> Option<String> {
    let ask = [
        "for-each-ref",
        "--contains=HEAD",
        "--format=%(refname) %(symref:lstrip=3)",
    ];
    let ask: Vec<_> = ask
        .map(String::from)
        .into_iter()
        .chain(gathering())
        .collect();
    let found = String::from_utf8(run(folder, &ask)?).ok()?;
    // Every branch has what is on it, and Git also answers with dev/this for dev.
    let own = branch(folder).map(|name| format!("refs/heads/{name}"));
    let counts = |name: &str| own.as_deref() != Some(name) && gathering().any(|main| main == name);
    let found = found.lines().filter_map(|line| line.split_once(' '));
    let found = found.filter(|(name, _)| counts(name));
    // The server says which one is its own HEAD.
    let found = found.filter_map(|(name, head)| match head {
        "" => name.rsplit('/').next(),
        head => Some(head),
    });
    let found: Vec<_> = found.collect();
    let main = MAIN.into_iter().find(|main| found.contains(main));
    main.or(found.first().copied()).map(Into::into)
}

/// Whether this is a worktree, so that its commits are in a repository somewhere else.
pub fn linked(folder: &Path) -> bool {
    admin(folder).is_some_and(|admin| admin.join("commondir").exists())
}

/// Whether this is a checkout, and not only something that has a file or folder like one.
pub fn checked_out(folder: &Path) -> bool {
    admin(folder).is_some_and(|admin| admin.join("HEAD").exists())
}

/// Whether worktrees somewhere else need this repository.
pub fn has_worktrees(folder: &Path) -> bool {
    let worktrees = folder.join(".git/worktrees").read_dir();
    worktrees.is_ok_and(|mut worktrees| worktrees.next().is_some())
}

fn count(folder: &Path, commits: &[&str]) -> Option<u64> {
    let answer = run(folder, &[&["rev-list", "--count"], commits].concat())?;
    str::from_utf8(&answer).ok()?.trim().parse().ok()
}

/// When something last changed. Zero when it isn't there.
type Time = (i64, i64);

fn time(path: &Path) -> Time {
    let info = path.metadata();
    info.map_or((0, 0), |info| (info.mtime(), info.mtime_nsec()))
}

/// Different after anything that Git does to a checkout, even when no file changes.
pub fn stamp(folder: &Path) -> Option<[Time; 3]> {
    let admin = admin(folder)?;
    Some(["index", "logs/HEAD", LOCKED].map(|name| time(&admin.join(name))))
}

/// Where Git keeps many branches and tags in one file.
const PACKED: [&str; 2] = ["packed-refs", "reftable/tables.list"];

/// Different after a branch that `merged` goes by moved.
pub fn gathered(folder: &Path) -> Option<Vec<Time>> {
    let shared = shared(&admin(folder)?);
    let names = gathering().chain(PACKED.map(String::from));
    Some(names.map(|name| time(&shared.join(name))).collect())
}

/// Different after any branch, tag or worktree of its repository came, moved or went.
pub fn refs(folder: &Path) -> Option<Time> {
    /// Git replaces a file to move a branch, which changes the folder it is in.
    fn newest(folder: &Path) -> Time {
        let inside = fs::read_dir(folder).into_iter().flatten().flatten();
        let folders = inside.filter(|item| item.file_type().is_ok_and(|kind| kind.is_dir()));
        let inside = folders.map(|item| newest(&item.path()));
        inside.fold(time(folder), Time::max)
    }
    let shared = shared(&admin(folder)?);
    let others = PACKED.into_iter().chain(["worktrees"]);
    let others = others.map(|name| time(&shared.join(name)));
    Some(others.fold(newest(&shared.join("refs")), Time::max))
}

/// When Git last did something to a checkout, in Unix seconds. Zero for any other folder.
pub fn touched(folder: &Path) -> u32 {
    let times = stamp(folder).into_iter().flatten().map(|(time, _)| time);
    let last = times.max().and_then(|time| time.try_into().ok());
    last.unwrap_or(0)
}

/// The branch that a checkout is on, without asking Git.
pub fn branch(folder: &Path) -> Option<String> {
    let head = fs::read_to_string(admin(folder)?.join("HEAD")).ok()?;
    Some(head.trim_end().strip_prefix("ref: refs/heads/")?.to_owned())
}

/// Where a repository can be cloned from again.
pub fn remote(folder: &Path) -> Option<String> {
    let all = run(folder, &["config", "--get-regexp", r"^remote\..*\.url$"])?;
    let first = String::from_utf8_lossy(&all);
    let url = first.lines().next()?.split_once(' ')?.1;
    // Some people have their password in it.
    if let Some((scheme @ ("http" | "https"), rest)) = url.split_once("://")
        && let Some((user, place)) = rest.split_once('@')
        && !user.contains('/')
    {
        return Some(format!("{scheme}://{place}"));
    }
    Some(url.to_owned())
}

/// The checkout that something is in, or is.
pub fn checkout(path: &Path) -> Option<&Path> {
    path.ancestors().find(|folder| {
        // Other tools leave a .git folder with only their own files.
        let git = folder.join(".git");
        git.is_file() || git.join("HEAD").exists()
    })
}

/// The checkout that a worktree belongs to, or the repository itself if that has none.
pub fn main_checkout(folder: &Path) -> Option<PathBuf> {
    let git = shared(&admin(folder)?).canonicalize().ok()?;
    match git.parent() {
        Some(main) if git.ends_with(".git") => Some(main.to_owned()),
        _ => Some(git),
    }
}

/// Which of these folders have files that Git keeps. Someone decided to, so they weren't only made
/// by a tool. `None` when Git can't tell.
pub fn tracked(folder: &Path, inside: &[PathBuf]) -> Option<Vec<PathBuf>> {
    let mut arguments: Vec<&OsStr> = ["ls-files", "-z", "--"].map(OsStr::new).into();
    let inside: Vec<_> = inside
        .iter()
        .filter_map(|path| path.strip_prefix(folder).ok())
        .collect();
    arguments.extend(inside.iter().map(|path| path.as_os_str()));
    let files = run(folder, &arguments)?;
    let files: Vec<_> = files
        .split(|&byte| byte == 0)
        .map(|file| Path::new(OsStr::from_bytes(file)))
        .collect();
    let kept = inside
        .into_iter()
        .filter(|path| files.iter().any(|file| file.starts_with(path)));
    Some(kept.map(|path| folder.join(path)).collect())
}

/// Which of these Git was told to leave alone. A name with a line break in it isn't one of them,
/// because Git answers with something else.
pub fn ignored(folder: &Path, inside: &[PathBuf]) -> Vec<PathBuf> {
    let inside = inside.iter().map(|path| path.as_os_str());
    let ask: Vec<_> = ["check-ignore", "--"]
        .map(OsStr::new)
        .into_iter()
        .chain(inside)
        .collect();
    // It fails when there are none.
    let found = run(folder, &ask).unwrap_or_default();
    let found = found
        .split(|&byte| byte == b'\n')
        .filter(|path| !path.is_empty());
    found.map(|path| OsStr::from_bytes(path).into()).collect()
}

/// The folder that all checkouts of a repository share.
fn shared(admin: &Path) -> PathBuf {
    let shared = fs::read(admin.join("commondir")).unwrap_or_default();
    admin.join(OsStr::from_bytes(shared.trim_ascii_end()))
}

/// The folder where Git keeps what it knows about this checkout.
fn admin(folder: &Path) -> Option<PathBuf> {
    let git = folder.join(".git");
    if git.is_dir() {
        return Some(git);
    }
    let data = fs::read(&git).ok()?;
    let to = data.strip_prefix(b"gitdir: ")?.trim_ascii_end();
    let to = folder.join(OsStr::from_bytes(to));
    to.join("HEAD").exists().then_some(to)
}

fn parse(status: &[u8]) -> State {
    let mut state = State::default();
    for line in status.split(|&byte| byte == 0) {
        let Some((kind, rest)) = line.split_at_checked(2) else {
            continue;
        };
        match kind {
            b"1 " | b"2 " | b"u " => state.changed += 1,
            b"? " => state.untracked.push(OsStr::from_bytes(rest).into()),
            b"! " => state.ignored.push(OsStr::from_bytes(rest).into()),
            b"# " => {
                let rest = String::from_utf8_lossy(rest);
                match rest.split_once(' ') {
                    Some(("branch.head", name)) if name != "(detached)" => {
                        state.branch = Some(name.to_owned());
                    }
                    Some(("branch.oid", id)) => {
                        state.empty = id == "(initial)";
                        state.commit = id.to_owned();
                    }
                    Some(("stash", count)) => state.stashed = count.parse().unwrap_or(1),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    state
}

/// Git itself, because the one in /usr/bin can ask to install Apple's tools instead.
static GIT: LazyLock<Option<(PathBuf, Version)>> = LazyLock::new(|| {
    let places: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/opt/homebrew/bin/git",
            "/usr/local/bin/git",
            "/Library/Developer/CommandLineTools/usr/bin/git",
            "/Applications/Xcode.app/Contents/Developer/usr/bin/git",
            "/Applications/GitHub Desktop.app/Contents/Resources/app/git/bin/git",
        ]
    } else {
        &["/usr/bin/git"]
    };
    let version = |git: &Path| {
        let version = output(Command::new(git).arg("--version"))?;
        let version = String::from_utf8_lossy(&version);
        let mut numbers = version.split_whitespace().nth(2)?.split('.');
        let mut next = || numbers.next()?.parse().ok();
        Some((next()?, next()?))
    };
    let found = places.iter().map(PathBuf::from).filter(|git| git.is_file());
    let found = found.filter_map(|git| version(&git).map(|version| (git, version)));
    // The first of the newest.
    found.rev().max_by_key(|&(_, version)| version)
});

fn run(folder: &Path, arguments: &[impl AsRef<OsStr>]) -> Option<Vec<u8>> {
    let (git, _) = GIT.as_ref()?;
    let mut git = Command::new(git);
    git.arg("-C")
        .arg(folder)
        .arg("--work-tree=.")
        .args(["-c", "core.fsmonitor=false"])
        .args(["-c", "core.hooksPath=/dev/null"])
        // There is more to gain from asking about several checkouts at once.
        .args(["-c", "core.preloadIndex=false"])
        .args(["-c", "core.quotePath=false"])
        .args(["-c", "status.showUntrackedFiles=normal"])
        .args(arguments)
        .env("GIT_ATTR_SOURCE", NO_ATTRIBUTES)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    // These would point it at another repository, in a hook for example.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
        git.env_remove(name);
    }
    output(&mut git)
}

/// What a command prints, if it ends well and in time.
fn output(command: &mut Command) -> Option<Vec<u8>> {
    let command = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let done = async { command.output().await.ok() };
    let late = async {
        smol::Timer::after(PATIENCE).await;
        None
    };
    let output = smol::block_on(smol::future::or(done, late))?;
    output.status.success().then_some(output.stdout)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testing;

    /// Runs Git the way a person would, with settings that don't depend on this computer.
    pub fn git(folder: &Path, arguments: &[&str]) {
        let status = std::process::Command::new(&GIT.as_ref().unwrap().0)
            .arg("-C")
            .arg(folder)
            .args(["-c", "user.name=Sam", "-c", "user.email=sam@example.com"])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(arguments)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        assert!(status.unwrap().success(), "git {arguments:?}");
    }

    /// A repository with one commit, and a server that has it.
    pub fn repository(folder: &Path) {
        let server = folder.with_extension("server");
        fs::create_dir_all(folder).unwrap();
        git(folder, &["init"]);
        fs::write(folder.join(".gitignore"), "node_modules\n.env\n").unwrap();
        fs::write(folder.join("main.js"), "1").unwrap();
        git(folder, &["add", "."]);
        git(folder, &["commit", "-m", "First"]);
        git(folder, &["init", "--bare", server.to_str().unwrap()]);
        git(
            folder,
            &["remote", "add", "origin", server.to_str().unwrap()],
        );
        git(folder, &["push", "-u", "origin", "main"]);
    }

    #[test]
    fn sees_everything_that_would_be_lost() {
        let root = testing::folder("git");
        let (main, tree) = (root.join("main"), root.join("tree"));
        repository(&main);
        git(&main, &["worktree", "add", tree.to_str().unwrap()]);
        let clean = state(&tree).unwrap();
        assert_eq!(clean.branch.as_deref(), Some("tree"));
        assert!(clean.kept && remote(&tree).is_some());
        assert_eq!(main_checkout(&tree), Some(main.clone()));
        assert_eq!(branch(&tree).as_deref(), Some("tree"));
        let before = stamp(&tree);
        let counts = |state: &State| (state.changed, state.untracked.len());
        assert_eq!((counts(&clean), unpushed(&main)), ((0, 0), Some(0)));
        assert_eq!(merged(&tree).as_deref(), Some("main"));

        fs::write(tree.join("main.js"), "22").unwrap();
        fs::write(tree.join("new.js"), "3").unwrap();
        fs::write(tree.join(".env"), "KEY=1").unwrap();
        let dirty = state(&tree).unwrap();
        assert_eq!(counts(&dirty), (1, 1));
        assert_eq!(dirty.ignored, [Path::new(".env")]);

        git(&tree, &["add", "new.js"]);
        git(&tree, &["commit", "-am", "Second"]);
        let ahead = state(&tree).unwrap();
        assert!(before.is_some() && stamp(&tree) != before);
        assert_eq!((counts(&ahead), unpushed(&main)), ((0, 0), Some(1)));
        assert!(ahead.kept && merged(&tree).is_none());
        git(&main, &["merge", "tree"]);
        assert_eq!(merged(&tree).as_deref(), Some("main"));
        // The server doesn't have it, and of course it has itself.
        assert_eq!(merged(&main), None);

        // Without a branch, nothing keeps the last commit.
        git(&tree, &["checkout", "--detach"]);
        assert!(state(&tree).unwrap().kept);
        fs::write(tree.join("main.js"), "4").unwrap();
        git(&tree, &["commit", "-am", "Third"]);
        let alone = state(&tree).unwrap();
        assert!(!alone.kept && alone.branch.is_none());

        fs::write(tree.join("main.js"), "5").unwrap();
        git(&tree, &["stash"]);
        assert_eq!(state(&main).unwrap().stashed, 1);
        assert!(has_worktrees(&main) && !has_worktrees(&tree));

        let before = stamp(&tree);
        git(&main, &["worktree", "lock", tree.to_str().unwrap()]);
        assert!(state(&tree).unwrap_err().contains("locked"));
        assert!(stamp(&tree) != before);
        fs::rename(&main, root.join("moved")).unwrap();
        assert!(state(&tree).unwrap_err().contains("only copy"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_counts_where_people_bring_their_work_together() {
        let root = testing::folder("git-merged");
        let (main, tree) = (root.join("main"), root.join("tree"));
        repository(&main);
        git(&main, &["worktree", "add", tree.to_str().unwrap()]);
        git(&tree, &["commit", "--allow-empty", "-m", "Second"]);
        let mut last = merged(&tree);
        let mut after = |ask: &[&str]| {
            let before = (gathered(&tree), refs(&tree));
            git(&main, ask);
            let now = merged(&tree);
            // Nobody should hear what was true before.
            assert!(now == last || gathered(&tree) != before.0, "{ask:?}");
            assert!(refs(&tree) != before.1, "{ask:?}");
            last = now.clone();
            now
        };
        // A branch for one thing can have any of those names in front.
        assert_eq!(after(&["push", "origin", "tree:refs/heads/dev/new"]), None);
        assert_eq!(after(&["branch", "main-2", "tree"]), None);
        let staging = after(&["push", "origin", "tree:refs/heads/staging"]);
        assert_eq!(staging.as_deref(), Some("staging"));
        // They can also go back to what they were.
        assert_eq!(after(&["push", "origin", ":staging"]), None);
        assert_eq!(after(&["merge", "tree"]).as_deref(), Some("main"));
        assert_eq!(after(&["reset", "--hard", "HEAD~"]), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn knows_who_made_a_commit() {
        let root = testing::folder("git-authored");
        let (repo, copy) = (root.join("repo"), root.join("copy"));
        repository(&repo);
        git(&repo, &["commit", "--allow-empty", "-m", "Second"]);
        assert!(authored(&repo));
        // A tool can get a commit that is on no server without anything that says so.
        fs::create_dir(&copy).unwrap();
        git(&copy, &["init"]);
        let from = repo.to_str().unwrap();
        git(&copy, &["fetch", from, "main"]);
        git(&copy, &["reset", "--hard", "FETCH_HEAD"]);
        assert!(checked_out(&copy) && !linked(&copy) && !authored(&copy));
        fs::write(copy.join("main.js"), "2").unwrap();
        git(&copy, &["commit", "-am", "Third"]);
        assert!(authored(&copy));
        // From here on, a server has it.
        git(&copy, &["remote", "add", "origin", from]);
        git(&copy, &["push", "origin", "HEAD:theirs"]);
        assert!(!authored(&copy));
        fs::write(root.join(".git"), "").unwrap();
        assert!(!checked_out(&root));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sees_what_git_was_told_to_overlook() {
        let root = testing::folder("git-overlooked");
        let (repo, inner) = (root.join("repo"), root.join("repo/inner"));
        repository(&repo);
        for bit in ["assume-unchanged", "skip-worktree"] {
            git(&repo, &["update-index", &format!("--{bit}"), "main.js"]);
            assert!(state(&repo).unwrap_err().contains("overlook"), "{bit}");
            git(&repo, &["update-index", &format!("--no-{bit}"), "main.js"]);
            assert!(state(&repo).is_ok(), "{bit}");
        }
        // Without a file, there is nothing to overlook.
        git(&repo, &["update-index", "--skip-worktree", "main.js"]);
        fs::remove_file(repo.join("main.js")).unwrap();
        assert!(state(&repo).is_ok());

        // One repository in another, without the file that says where it is from.
        repository(&inner);
        git(&repo, &["add", "inner"]);
        git(&repo, &["commit", "-m", "Inner"]);
        assert!(state(&repo).unwrap().submodules);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn never_runs_what_a_repository_names() {
        let root = testing::folder("git-hostile");
        let (repo, proof) = (root.join("repo"), root.join("proof"));
        repository(&repo);
        let run = format!("touch {}; cat", proof.display());
        for name in ["core.fsmonitor", "filter.bad.clean", "diff.external"] {
            git(&repo, &["config", name, &run]);
        }
        fs::write(repo.join(".gitattributes"), "* filter=bad\n").unwrap();
        fs::write(repo.join("main.js"), "2").unwrap();
        let found = state(&repo).unwrap();
        assert_eq!((found.changed, found.untracked.len()), (1, 1));
        assert!(!proof.exists());
        fs::create_dir_all(repo.join(".git/info")).unwrap();
        fs::write(repo.join(".git/info/attributes"), "* filter=bad\n").unwrap();
        assert!(state(&repo).is_err() && !proof.exists());
        let tree = root.join("tree");
        git(&repo, &["config", "--unset", "filter.bad.clean"]);
        git(&repo, &["worktree", "add", tree.to_str().unwrap()]);
        assert!(state(&tree).is_err());

        // It can also claim to be about another folder.
        fs::remove_file(repo.join(".git/info/attributes")).unwrap();
        git(&repo, &["config", "core.worktree", tree.to_str().unwrap()]);
        assert_eq!(state(&repo).unwrap().untracked.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn finds_folders_that_git_keeps() {
        let root = testing::folder("git-tracked");
        let repo = root.join("repo");
        repository(&repo);
        for name in ["vendor", "bin", "node_modules"] {
            fs::create_dir(repo.join(name)).unwrap();
            fs::write(repo.join(name).join("file"), "1").unwrap();
        }
        git(&repo, &["add", "vendor"]);
        let folders = ["vendor", "bin", "node_modules"].map(|name| repo.join(name));
        assert_eq!(tracked(&repo, &folders).unwrap(), [repo.join("vendor")]);
        assert_eq!(tracked(&root, &folders), None);
        assert_eq!(checkout(&folders[0]), Some(&*repo));
        fs::create_dir_all(root.join(".git/gk")).unwrap();
        assert_eq!(checkout(&root.join("other")), None);
        for (url, shown) in [
            (
                "https://sam:secret@example.com/a.git",
                "https://example.com/a.git",
            ),
            ("ssh://git@example.com/a.git", "ssh://git@example.com/a.git"),
            ("https://example.com/@a/b", "https://example.com/@a/b"),
        ] {
            git(&repo, &["remote", "set-url", "origin", url]);
            assert_eq!(remote(&repo).as_deref(), Some(shown));
        }
        fs::remove_dir_all(root).unwrap();
    }
}

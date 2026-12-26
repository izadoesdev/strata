//! Runs the command line the way people and programs do, with a home folder of its own.
use serde_json::Value;
use std::{
    fs::{self, File},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, SystemTime},
};

const SIZE: usize = 2_000_000;

/// A folder, and what time it is there. That stands still, so that files can keep theirs.
struct Home(PathBuf, SystemTime);

impl Home {
    fn new(name: &str) -> Self {
        let folder = format!("strata-cli-{name}-{}", std::process::id());
        let home = std::env::temp_dir().canonicalize().unwrap().join(folder);
        fs::create_dir_all(home.join("Library/Caches")).unwrap();
        Self(home, SystemTime::now())
    }

    fn write(&self, path: &str, length: usize) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![1; length]).unwrap();
        path
    }

    /// As if nobody had touched anything in this folder for so long.
    fn rest(&self, folder: &str, days: u64) {
        let time = self.1 - Duration::from_secs(days * 86_400);
        let mut pending = vec![self.0.join(folder)];
        while let Some(path) = pending.pop() {
            if path.is_dir() {
                pending.extend(
                    fs::read_dir(&path)
                        .unwrap()
                        .map(|item| item.unwrap().path()),
                );
            }
            File::open(path).unwrap().set_modified(time).unwrap();
        }
    }

    fn git(&self, folder: &str, arguments: &[&str]) {
        let done = Command::new("git")
            .args(["-c", "user.name=Sam", "-c", "user.email=sam@example.com"])
            .args(arguments)
            .current_dir(self.0.join(folder))
            .output();
        let done = done.unwrap();
        assert!(done.status.success(), "{done:?}");
    }

    fn run(&self, arguments: &[&str]) -> Output {
        let mut strata = Command::new(env!("CARGO_BIN_EXE_strata"));
        let strata = strata
            .args(arguments)
            .current_dir(&self.0)
            .env("HOME", &self.0);
        strata.output().unwrap()
    }

    fn json(&self, arguments: &[&str]) -> Value {
        let output = self.run(&[arguments, &["--json"]].concat());
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn path(&self, path: &str) -> String {
        self.0.join(path).to_str().unwrap().to_owned()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

fn paths(items: &Value) -> Vec<&str> {
    let items = items.as_array().unwrap().iter();
    items.map(|item| item["path"].as_str().unwrap()).collect()
}

fn text(bytes: &[u8]) -> &str {
    str::from_utf8(bytes).unwrap()
}

#[test]
fn answers_about_what_is_there() {
    let home = Home::new("answers");
    home.write("work/film.mov", 3 * SIZE);
    home.write("work/notes.txt", 10);
    home.write("work/app/Cargo.toml", 10);
    home.write("work/app/target/debug/app", SIZE);
    home.rest("work", 30);

    let list = home.json(&["ls", "work"]);
    let expected = ["work/film.mov", "work/app", "work/notes.txt"];
    assert_eq!(paths(&list["items"]), expected.map(|path| home.path(path)));
    assert_eq!(list["scan"]["complete"], true);
    let one = home.json(&["ls", "work", "-n", "1"]);
    assert_eq!(
        (paths(&one["items"]).len(), &one["more"]["count"]),
        (1, &2.into())
    );

    for (arguments, found) in [
        (vec!["find", "*.mov", "work"], "work/film.mov"),
        (vec!["find", "TARG", "work"], "work/app/target"),
        (
            vec!["find", "a", "work", "--kind", "builds"],
            "work/app/target",
        ),
        (vec!["find", "./work", "--min", "5MB"], "work/film.mov"),
    ] {
        let list = home.json(&arguments);
        assert_eq!(paths(&list["items"]), [home.path(found)], "{arguments:?}");
    }
    assert!(paths(&home.json(&["find", "work/", "--idle", "6w"])["items"]).is_empty());

    let target = home.json(&["why", "work/app/target"]);
    assert_eq!(
        [&target["verdict"], &target["what"], &target["back"]],
        ["safe", "Rust build output", "cargo build"]
    );
    assert!(target["frees"].as_u64().unwrap() >= SIZE as u64);
    let inside = home.json(&["why", "work/app/target/debug"]);
    assert_eq!(inside["part_of"]["path"], home.path("work/app/target"));
    let film = home.json(&["why", "work/film.mov"]);
    assert_eq!([&film["verdict"], &film["kind"]], ["unknown", "media"]);

    let changes = home.json(&["changes", "1d", "work"]);
    assert_eq!(changes["remembered"], false);
    let made = paths(&changes["items"]);
    assert!(made.contains(&&*home.path("work/film.mov")), "{changes}");
}

#[test]
fn fails_the_way_programs_expect() {
    let home = Home::new("fails");
    home.write("file", 10);
    for (arguments, code, message) in [
        (vec!["browse"], 1, "strata ls"),
        (vec!["claen"], 2, "'clean'"),
        (vec!["ls", "--min", "many"], 2, "500MB"),
        (vec!["ls", "missing"], 1, "missing"),
        (vec!["ls", "file"], 1, "strata why file"),
        (vec!["trash", "missing"], 1, "missing"),
    ] {
        let output = home.run(&arguments);
        let error = text(&output.stderr);
        assert!(
            output.status.code() == Some(code) && error.contains(message),
            "{arguments:?}: {error}"
        );
        assert!(output.stdout.is_empty());
    }
    let output = home.run(&["browse", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(answer["error"].as_str().unwrap().contains("strata ls"));
    let output = home.run(&["ls", "missing", "--json"]);
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(answer["error"].as_str().unwrap().contains("missing"));
}

/// On a Mac, this would use the real Trash.
#[test]
#[cfg_attr(target_os = "macos", ignore = "Moves files to the real Trash and back")]
fn cleans_puts_back_and_empties() {
    let home = Home::new("cleans");
    for site in ["one", "two"] {
        home.write(&format!("work/{site}/bun.lock"), 10);
    }
    home.write("work/one/node_modules/package/index.js", SIZE);
    home.write("work/two/node_modules/package/index.js", 2 * SIZE);
    home.rest("work", 60);
    let [one, two] = ["one", "two"].map(|site| home.0.join("work").join(site).join("node_modules"));

    let plan = home.json(&["clean", "work"]);
    assert_eq!(
        paths(&plan["safe"]["items"]),
        [two.to_str(), one.to_str()].map(Option::unwrap)
    );
    let enough = home.json(&["clean", "3MB", "work"]);
    assert_eq!(paths(&enough["safe"]["items"]), [two.to_str().unwrap()]);
    assert!(one.exists() && two.exists());
    assert_eq!(home.run(&["empty"]).status.code(), Some(0));

    let moved = home.json(&["clean", "work", "--yes"]);
    assert_eq!(moved["done"].as_array().unwrap().len(), 2);
    assert_eq!(moved["frees"], plan["frees"]);
    assert!(!one.exists() && !two.exists());
    let unsure = home.run(&["empty"]);
    assert!(unsure.status.code() == Some(1) && text(&unsure.stderr).contains("--yes"));

    // The last things to go come back first.
    let film = home.write("work/film.mov", SIZE);
    home.json(&["trash", "work/film.mov"]);
    assert!(!film.exists());
    assert_eq!(home.json(&["undo"])["done"][0], film.to_str().unwrap());
    assert!(film.exists() && !one.exists());
    home.json(&["undo"]);
    assert!(one.join("package/index.js").exists() && two.exists());
    assert!(home.json(&["undo"])["done"].as_array().unwrap().is_empty());

    home.json(&["clean", "work", "--yes"]);
    let trash = || home.json(&["./work"])["trash"]["count"].clone();
    assert_eq!(trash(), 2);
    let emptied = home.json(&["empty", "--yes"]);
    assert_eq!(emptied["done"].as_array().unwrap().len(), 2);
    assert_eq!(trash(), 0);
    assert!(home.json(&["undo"])["done"].as_array().unwrap().is_empty());
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "Moves files to the real Trash and back")]
fn keeps_unsaved_work_unless_told_otherwise() {
    let home = Home::new("unsaved");
    let main = home.write("work/main.js", SIZE);
    home.git("work", &["init"]);
    let refused = home.run(&["trash", "work"]);
    let error = text(&refused.stderr);
    assert!(
        refused.status.code() == Some(1) && error.contains("isn’t committed"),
        "{error}"
    );
    assert!(main.exists());
    let moved = home.json(&["trash", "work", "work/main.js", "--yes"]);
    assert_eq!(moved["done"].as_array().unwrap().len(), 1);
    assert!(!main.exists());
    home.json(&["undo"]);
    assert!(main.exists() && home.0.join("work/.git").exists());
}

#[test]
fn asks_git_again_before_anything_goes() {
    let home = Home::new("again");
    home.write("work/main.js", SIZE);
    home.git("work", &["init"]);
    home.git("work", &["add", "."]);
    home.git("work", &["commit", "-m", "First"]);
    home.git("work", &["worktree", "add", "../tree"]);
    home.rest("tree", 30);
    let verdict = |arguments: &[&str]| home.json(arguments)["verdict"].clone();
    assert_eq!(verdict(&["why", "tree"]), "safe");
    // The size and the time still say that nothing changed.
    fs::write(home.0.join("tree/main.js"), vec![2; SIZE]).unwrap();
    home.rest("tree", 30);
    assert_eq!(verdict(&["why", "tree"]), "safe");
    let refused = home.run(&["trash", "tree"]);
    assert!(refused.status.code() == Some(1) && home.0.join("tree").exists());
    assert_eq!(verdict(&["why", "tree", "--fresh"]), "only_copy");
    assert_eq!(verdict(&["why", "tree"]), "only_copy");
}

#[test]
fn a_link_never_stands_for_what_it_leads_to() {
    let home = Home::new("links");
    let film = home.write("work/film.mov", SIZE);
    symlink(home.0.join("work"), home.0.join("shortcut")).unwrap();
    // Shells add the slash when they complete a name.
    for name in ["shortcut", "shortcut/"] {
        let refused = home.run(&["trash", name]);
        assert_eq!(refused.status.code(), Some(1));
        assert!(text(&refused.stdout).contains("a link"), "{refused:?}");
        assert_eq!(home.json(&["why", name])["path"], home.path("shortcut"));
    }
    assert!(film.exists());
}

#[test]
fn idle_leaves_out_everything_that_changed_since() {
    let home = Home::new("idle");
    for name in ["Library/Caches/one/data", "Library/Caches/two/data"] {
        home.write(name, SIZE);
    }
    home.rest("Library", 60);
    let caches = home.json(&["clean", "Library", "--idle", "30d"]);
    assert_eq!(paths(&caches["safe"]["items"]).len(), 2);
    let caches = home.json(&["clean", "Library", "--idle", "90d"]);
    assert!(paths(&caches["safe"]["items"]).is_empty());
    for (idle, groups) in [("30d", 1), ("90d", 0)] {
        let found = home.json(&["duplicates", "Library", "--idle", idle]);
        assert_eq!(found["groups"].as_array().unwrap().len(), groups, "{idle}");
    }
}

#[test]
fn overview_is_what_a_place_alone_means() {
    let home = Home::new("overview");
    home.write("work/film.mov", 3 * SIZE);
    let [short, long] =
        [vec!["./work"], vec!["overview", "work"]].map(|arguments| home.json(&arguments));
    assert_eq!(short["largest"], long["largest"]);
    assert_eq!(short["kinds"][0]["kind"], "media");
    let place = Path::new(short["scan"]["places"][0].as_str().unwrap());
    assert_eq!(place, home.0.join("work"));
}

#[test]
fn the_program_in_the_app_answers_too() {
    let home = Home::new("app");
    let app = home.0.join("Strata");
    symlink(env!("CARGO_BIN_EXE_strata"), &app).unwrap();
    for argument in ["--version", "--help", "undo"] {
        let mut answer = Command::new(&app);
        let answer = answer.arg(argument).env("HOME", &home.0).output();
        assert_eq!(answer.unwrap(), home.run(&[argument]));
    }
}

#[test]
fn pipes_keep_complete_paths_and_never_send_terminal_controls() {
    let home = Home::new("pipes");
    let name = format!("work/{}/recording.mov", "開発".repeat(32));
    let file = home.write(&name, SIZE);
    home.write("work/untrusted\x1b[2J\nname.zip", SIZE);
    for args in [
        &["find", "work/"][..],
        &["why", &name],
        &["overview", "work"],
    ] {
        let output = home.run(args);
        assert!(output.status.success(), "{args:?}");
        let result = text(&output.stdout);
        assert!(!result.contains('\x1b'));
        assert!(result.contains(file.to_str().unwrap()), "{result}");
    }
    for folder in [
        "Assets",
        "ProjectSettings",
        "Library",
        "node_modules",
        ".next",
    ] {
        home.write(&format!("work/{folder}/file"), 2000);
    }
    let output = home.run(&["ls", "work"]);
    let result = text(&output.stdout);
    assert!(!result.contains('\x1b') && !result.contains("\nname.zip"));
    assert!(result.contains("untrusted") && result.contains("name.zip"));
    for item in home.json(&["ls", "work"])["items"].as_array().unwrap() {
        if let Some(what) = item["what"].as_str() {
            assert!(result.contains(what), "{result}");
        }
    }
    assert!(home.run(&["--help"]).stdout.iter().all(|&byte| byte != 27));
}

#[test]
fn piped_clean_is_a_plan_even_with_a_size() {
    let home = Home::new("plan");
    home.write("work/app/Cargo.toml", 1);
    let built = home.write("work/app/target/app", SIZE);
    home.rest("work", 90);
    let output = home.run(&["clean", "1MB", "work"]);
    let plan = text(&output.stdout);
    assert!(output.status.success() && built.exists());
    assert!(plan.contains(&home.path("work/app/target")));
    assert!(!plan.contains('\x1b') && output.stderr.is_empty());
}

#[test]
fn what_could_go_comes_in_groups() {
    let home = Home::new("groups");
    for name in ["Library/Caches/one/data", "Library/Caches/two/data"] {
        home.write(name, SIZE);
    }
    home.rest("Library", 60);
    home.write("work/main.js", 10);
    fs::write(home.0.join("work/.gitignore"), "builds\n").unwrap();
    home.git("work", &["init"]);
    for version in 1..=6 {
        let build = format!("work/builds/App-1.{version}");
        home.write(&format!("{build}/app"), 2 * SIZE);
        home.rest(&build, 60 - 5 * version);
    }

    let plan = home.json(&["clean", "."]);
    let groups = |answer: &Value| -> Vec<_> {
        let groups = answer["groups"].as_array().unwrap().iter();
        let about =
            |group: &Value| ["verdict", "name"].map(|of| group[of].as_str().unwrap().to_owned());
        groups
            .map(|group| (about(group), group["count"].as_u64().unwrap()))
            .collect()
    };
    let group = |verdict: &str, name: &str, count| ([verdict, name].map(String::from), count);
    let older = group("unknown", "Older builds/App-*", 3);
    assert_eq!(groups(&plan), [group("safe", "Caches", 2), older.clone()]);
    assert_eq!(plan["frees"], plan["groups"][0]["frees"]);
    let mut old = paths(&plan["unknown"]["items"]);
    old.sort_unstable();
    assert_eq!(
        old,
        [1, 2, 3].map(|version| home.path(&format!("work/builds/App-1.{version}")))
    );

    // The folder has to stay, but not everything in it.
    let why = home.json(&["why", "work"]);
    assert_eq!(
        (&why["verdict"], groups(&why)),
        (&"only_copy".into(), vec![older])
    );
    assert_eq!(why["groups"][0]["frees"], plan["groups"][1]["frees"]);

    let overview = home.json(&["overview", ".", "-n", "1"]);
    assert_eq!(overview["largest"].as_array().unwrap().len(), 1);
    let clean = &overview["clean"];
    assert_eq!(
        [&clean["safe"]["count"], &clean["unknown"]["count"]],
        [2, 3]
    );
    assert_eq!(clean["frees"], plan["frees"]);
}

#[test]
fn browse_ends_when_its_terminal_closes() {
    use std::{
        io::{self, Read},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::process::{CommandExt, ExitStatusExt},
        },
        ptr::null_mut,
        thread,
    };
    let home = Home::new("hangup");
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty returns two new descriptors, each owned by one File.
    let (mut master, slave) = unsafe {
        assert_eq!(
            libc::openpty(&mut master, &mut slave, null_mut(), null_mut(), null_mut()),
            0
        );
        assert_eq!(libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC), 0);
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    let mut command = Command::new(env!("CARGO_BIN_EXE_strata"));
    command
        .args(["browse", "."])
        .current_dir(&home.0)
        .env("HOME", &home.0)
        .env("TERM", "xterm")
        .stdin(slave.try_clone().unwrap())
        .stdout(slave);
    // SAFETY: only async-signal-safe operations in the child before exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    drop(command);
    let mut fd = libc::pollfd {
        fd: master.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll has one valid descriptor. Wait for the alternate screen.
    let ready = unsafe { libc::poll(&mut fd, 1, 5000) };
    let opened = ready > 0 && master.read_exact(&mut [0; 8]).is_ok();
    drop(master);
    for _ in 0..100 {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(opened);
            assert_eq!(status.signal(), Some(libc::SIGHUP));
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("Browse stayed alive after its terminal closed");
}

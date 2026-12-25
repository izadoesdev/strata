//! Which folders are in use right now, and by what.
use crate::{index::short, mac::running};
use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
};

/// A program, by the name that people know it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub name: String,
    pub id: i32,
    /// It only waits for someone to type something.
    pub shell: bool,
}

impl Program {
    /// Why something has to wait for it.
    pub fn using(&self) -> String {
        format!("{} is using it.", self.name)
    }
}

/// Every folder that a program works in, runs from or has a file open in, and those files.
#[derive(Default)]
pub struct Busy(HashMap<PathBuf, Program>);

impl Busy {
    pub fn now() -> Self {
        let mut busy = Self::default();
        let mut program: Option<Program> = None;
        let me = std::process::id() as i32;
        running::each(|id, place| {
            // The first place is where it runs from.
            if program.as_ref().is_none_or(|program| program.id != id) {
                program = Some(named(id, place));
            }
            if id != me
                && let Some(program) = &program
            {
                busy.add(program, place);
            }
        });
        busy
    }

    /// As if this program was there.
    #[cfg(test)]
    pub fn note(&mut self, program: &str, place: &Path) {
        self.add(&named(1, Path::new(program)), place);
    }

    fn add(&mut self, program: &Program, place: &Path) {
        for folder in short(place).ancestors() {
            match self.0.get_mut(folder) {
                None => {
                    self.0.insert(folder.to_owned(), program.clone());
                }
                Some(known) if known.shell && !program.shell => *known = program.clone(),
                // Someone has already been through the folders above.
                Some(_) => break,
            }
        }
    }

    /// Something that uses this file, or anything in this folder. A shell only counts when nothing
    /// else does.
    pub fn who(&self, place: &Path) -> Option<&Program> {
        self.0.get(short(place))
    }
}

fn named(id: i32, path: &Path) -> Program {
    // Apps have programs of their own inside, and people know the outermost.
    let app = path
        .iter()
        .find_map(|part| part.to_str()?.strip_suffix(".app"));
    // Some tools are in a folder with all of their versions, and only called 2.1.3 there.
    let number = |part: &&str| part.starts_with(|c: char| c.is_ascii_digit());
    let mut parts = path.iter().rev().filter_map(OsStr::to_str);
    let tool = parts.find(|part| !number(part) && !matches!(*part, "versions" | "bin"));
    let name = app.or(tool).unwrap_or_default().to_owned();
    let shell = matches!(
        name.as_str(),
        "zsh" | "bash" | "fish" | "sh" | "nu" | "tmux" | "login" | "screen" | "zellij" | "sleep"
    );
    Program { name, id, shell }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use std::{fs, process::Command};

    #[test]
    fn knows_who_is_in_a_folder() {
        let root = testing::folder("busy");
        let (work, idle) = (root.join("work/inner"), root.join("idle"));
        fs::create_dir_all(&work).unwrap();
        fs::create_dir(&idle).unwrap();
        let tail = Command::new("/usr/bin/tail")
            .args(["-f", "/dev/null"])
            .current_dir(&work)
            .spawn();
        let mut tail = tail.unwrap();
        // It takes a moment until it is the program it was started as.
        let mut found = None;
        for _ in 0..100 {
            found = Busy::now().who(&root.join("work")).cloned();
            if found.as_ref().is_some_and(|program| program.name == "tail") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let expected = Program {
            name: "tail".into(),
            id: tail.id() as i32,
            shell: false,
        };
        assert_eq!(found, Some(expected));
        assert_eq!(Busy::now().who(&idle), None);
        tail.kill().unwrap();
        tail.wait().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_shell_only_counts_by_itself() {
        let app = "/Applications/Code.app/Contents/Frameworks/Code Helper.app/Contents/Code Helper";
        let (shell, editor) = (named(1, Path::new("/bin/zsh")), named(2, Path::new(app)));
        assert_eq!((shell.shell, editor.name.as_str()), (true, "Code"));
        let version = named(1, Path::new("/home/.local/share/claude/versions/2.1.3"));
        assert_eq!(version.name, "claude");
        for order in [[&shell, &editor], [&editor, &shell]] {
            let mut busy = Busy::default();
            for program in order {
                busy.add(program, Path::new("/work/project"));
            }
            assert_eq!(busy.who(Path::new("/work")), Some(&editor));
        }
        let mut busy = Busy::default();
        busy.add(&shell, Path::new("/work/project"));
        busy.add(&editor, Path::new("/work/other"));
        assert_eq!(busy.who(Path::new("/work")), Some(&editor));
        assert_eq!(busy.who(Path::new("/work/project")), Some(&shell));
    }
}

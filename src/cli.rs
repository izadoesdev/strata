//! The command line. Every command answers in text for people, and with --json for programs.
use crate::{
    advice::{Judge, enough},
    duplicates::Search,
    engine, git,
    hashes::Hashes,
    index::Listing,
    kind::Kind,
    print,
    report::{self, Clean, Copies, Duplicates, Rest, Scan},
    scan::{Progress, small_files},
    text::{parse_ago, parse_bytes},
};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueHint};
use serde::Serialize;
use std::{
    cmp::Reverse,
    env,
    ffi::{OsStr, OsString},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::{Duration, Instant},
};

/// An overview shouldn't wait longer than this for a better number.
const PATIENCE: Duration = Duration::from_secs(1);

/// See what takes the space on your Mac, and what could go.
#[derive(Parser)]
#[command(
    name = "strata",
    version,
    max_term_width = 100,
    infer_subcommands = false
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[command(flatten)]
    how: How,
}

#[derive(Args)]
struct How {
    /// Answer with JSON
    #[arg(long, global = true)]
    json: bool,
    /// Read everything again, not only what changed
    #[arg(long, global = true)]
    fresh: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Where the space is. This is what `strata` does by itself
    #[command(aliases = ["status", "scan"])]
    Overview {
        /// Folders or drives [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
    },
    /// What is in a folder
    Ls {
        #[arg(default_value = ".", value_hint = ValueHint::DirPath)]
        path: PathBuf,
        #[command(flatten)]
        filter: Filter,
    },
    /// The largest things anywhere, by name, kind, size or age
    #[command(aliases = ["top", "large"])]
    Find {
        /// Part of a name, or a whole one with `*` for anything
        name: Option<String>,
        /// Folders or drives [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
        /// Only this kind
        #[arg(long, value_name = "KIND")]
        kind: Option<Kind>,
        #[command(flatten)]
        filter: Filter,
    },
    /// Everything that could go, and what that would mean
    #[command(alias = "cleanup")]
    Clean {
        /// How much space you need, such as 20GB, or where to look [default: the whole disk]
        #[arg(value_name = "SIZE|PATH", value_hint = ValueHint::DirPath)]
        wanted: Vec<PathBuf>,
        /// Move everything safe to the Trash without asking
        #[arg(short, long)]
        yes: bool,
        #[command(flatten)]
        filter: Filter,
    },
    /// Git repositories and worktrees
    #[command(alias = "worktrees")]
    Projects {
        /// Folders or drives [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
        #[command(flatten)]
        filter: Filter,
    },
    /// Files with the same contents
    Duplicates {
        /// Folders or drives [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
        #[command(flatten)]
        filter: Filter,
    },
    /// How much each kind of file takes
    #[command(alias = "categories")]
    Kinds {
        /// Folders or drives [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
    },
    /// Open the app
    Open {
        /// Folders or drives [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
    },
    /// Print a script that completes commands in your shell
    #[command(hide = true)]
    Completions { shell: clap_complete::Shell },
}

#[derive(Args, Default)]
struct Filter {
    /// Show this many
    #[arg(short = 'n', long, value_name = "COUNT")]
    limit: Option<usize>,
    /// Only what takes at least this much, such as 500MB
    #[arg(long, value_name = "SIZE", value_parser = size)]
    min: Option<u64>,
    /// Only what hasn't changed for this long, such as 30d, 8w, 6mo or 1y
    #[arg(long, value_name = "TIME", value_parser = ago)]
    idle: Option<u32>,
}

fn size(text: &str) -> Result<u64, &'static str> {
    parse_bytes(text).ok_or("write a size such as 500MB or 20GB")
}

fn ago(text: &str) -> Result<u32, &'static str> {
    parse_ago(text).ok_or("write a time such as 12h, 30d, 8w, 6mo or 1y")
}

impl Filter {
    fn limit(&self) -> usize {
        self.limit.unwrap_or(20)
    }

    fn fits<'a>(&'a self, index: &'a Listing) -> impl Fn(u32) -> bool + 'a {
        |id| {
            // A project isn't in use because a tool changed something in it.
            let changed = index
                .projects
                .get(&id)
                .map_or(index[id].changed, |p| p.changed);
            index[id].bytes >= self.min.unwrap_or(0)
                && self
                    .idle
                    .is_none_or(|before| changed != 0 && changed < before)
        }
    }
}

/// Answers a command. Returns the places to open a window for, if that is what was asked.
pub fn run() -> Option<Vec<PathBuf>> {
    let mut arguments: Vec<_> = env::args_os().collect();
    // Finder and `open` start the app like this.
    let name = arguments
        .first()
        .and_then(|name| Path::new(name).file_name());
    if name == Some(OsStr::new("Strata"))
        && !arguments.get(1).is_some_and(|first| is_command(first))
    {
        let paths = arguments.into_iter().skip(1);
        let paths = paths.filter(|path| !path.as_encoded_bytes().starts_with(b"-"));
        return Some(paths.map(|path| absolute(path.into())).collect());
    }
    if implied(&arguments) {
        arguments.insert(1, "overview".into());
    }
    let cli = Cli::parse_from(arguments);
    if let Command::Open { paths } = cli.command {
        return Some(paths.into_iter().map(absolute).collect());
    }
    if let Err(error) = answer(cli.command, &cli.how)
        && error.kind() != io::ErrorKind::BrokenPipe
    {
        print::failed(&error, cli.how.json);
        std::process::exit(1);
    }
    None
}

fn absolute(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

fn is_command(word: &OsStr) -> bool {
    let cli = Cli::command();
    let mut commands = cli.get_subcommands();
    word == "help"
        || commands.any(|command| {
            command.get_name() == word || command.get_all_aliases().any(|alias| alias == word)
        })
}

/// Whether someone left out the command, as in `strata ~/Dev`. Anything that is neither a command
/// nor a place is more likely misspelled.
fn implied(arguments: &[OsString]) -> bool {
    let flag = |word: &&OsString| word.as_encoded_bytes().starts_with(b"-");
    let given = arguments.iter().skip(1);
    match given.clone().find(|word| !flag(word)) {
        Some(word) => {
            !is_command(word)
                && (word.as_encoded_bytes().contains(&b'/') || Path::new(word).exists())
        }
        None => !given
            .clone()
            .any(|word| matches!(word.to_str(), Some("-h" | "--help" | "-V" | "--version"))),
    }
}

fn answer(command: Command, how: &How) -> io::Result<()> {
    match command {
        Command::Overview { paths } => {
            let listing = look(&paths, how, None)?;
            let judge = Judge::new(&listing, None);
            let advice = judge.all();
            let until = Instant::now() + PATIENCE;
            let weights = judge.weigh(&advice, &AtomicU64::default(), Some(until));
            let frees = weights.map(|weights| weights.back(|_| true));
            let overview = report::overview(&listing, &advice, frees, 10);
            show(how, &overview, print::overview)
        }
        Command::Ls { path, filter } => {
            if path.is_file() {
                return Err(io::Error::other("That is a file. Try strata why with it."));
            }
            let mut listing = look(&[path], how, None)?;
            let folder = listing.roots[0];
            if listing.outdated(folder) {
                let small = small_files(&listing, folder)?;
                let _ = listing.show(small);
            }
            let ids = report::contents(&listing, filter.fits(&listing));
            show(
                how,
                &report::list(&listing, ids, filter.limit()),
                print::list,
            )
        }
        Command::Find {
            name,
            paths,
            kind,
            filter,
        } => {
            let listing = look(&paths, how, None)?;
            let fits = filter.fits(&listing);
            let fits = |id: u32| fits(id) && kind.is_none_or(|kind| listing[id].kind == kind);
            let ids = report::find(&listing, name.as_deref(), fits);
            show(
                how,
                &report::list(&listing, ids, filter.limit()),
                print::list,
            )
        }
        Command::Clean {
            wanted,
            yes,
            filter,
        } => clean(wanted, yes, &filter, how),
        Command::Projects { paths, filter } => {
            let listing = look(&paths, how, None)?;
            let fits = filter.fits(&listing);
            let projects = report::projects(&listing, filter.limit(), git::branch, fits);
            show(how, &projects, print::projects)
        }
        Command::Duplicates { paths, filter } => duplicates(&paths, &filter, how),
        Command::Kinds { paths } => {
            let listing = look(&paths, how, None)?;
            show(how, &report::kinds(&listing), print::kinds)
        }
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "strata", &mut io::stdout());
            Ok(())
        }
        Command::Open { .. } => unreachable!("a window"),
    }
}

/// Reads these places, or the whole disk, and shows how that goes.
fn look(paths: &[PathBuf], how: &How, shortest: Option<u64>) -> io::Result<Listing> {
    let whole = [PathBuf::from("/")];
    let paths = if paths.is_empty() { &whole } else { paths };
    let progress = Arc::<Progress>::default();
    let index = print::waiting("Reading", &progress.items, || {
        engine::look(paths, how.fresh, shortest, &progress)
    });
    let index = index.map_err(io::Error::other)?;
    if index.is_empty() {
        let (path, reason) = &index.errors[0];
        return Err(io::Error::other(format!("{}: {reason}", path.display())));
    }
    Ok(Listing::new(Arc::new(index)))
}

fn clean(mut paths: Vec<PathBuf>, yes: bool, filter: &Filter, how: &How) -> io::Result<()> {
    // Nobody has a folder called 20GB. If they do, they mean that.
    let first = paths.first().filter(|path| !path.exists());
    let wanted = first.and_then(|path| parse_bytes(path.to_str()?));
    if wanted.is_some() {
        paths.remove(0);
    }
    let listing = look(&paths, how, None)?;
    let judge = Judge::new(&listing, filter.idle);
    let mut advice = judge.all();
    advice.retain(|advice| listing[advice.id].bytes >= filter.min.unwrap_or(0));
    let seen = AtomicU64::default();
    let weights = print::waiting("Weighing", &seen, || judge.weigh(&advice, &seen, None));
    let weights = weights.unwrap_or_default();
    let _ = (yes, wanted.map(|wanted| enough(&advice, &weights, wanted)));
    let answer = Clean {
        frees: weights.back(|_| true),
        items: report::suggestions(&listing, &advice, &weights),
        scan: Scan::new(&listing),
    };
    show(how, &answer, print::clean)
}

fn duplicates(paths: &[PathBuf], filter: &Filter, how: &How) -> io::Result<()> {
    let min = filter.min.unwrap_or(1_000_000).max(1);
    let listing = look(paths, how, Some(min))?;
    let search = Search {
        hashes: Hashes::open(),
        ..Default::default()
    };
    let groups = Mutex::new(vec![]);
    print::waiting("Comparing", &search.checked, || {
        search.run(
            listing.candidates(min..u64::MAX),
            |id| listing.path(id),
            |group| groups.lock().unwrap().push(group),
        )
    });
    let mut groups: Vec<_> = groups
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|ids| Copies {
            bytes: listing[ids[0]].bytes,
            frees: listing[ids[0]].bytes * (ids.len() as u64 - 1),
            paths: ids.iter().map(|&id| listing.path(id)).collect(),
        })
        .collect();
    groups.sort_by_key(|copies| Reverse(copies.frees));
    let frees = groups.iter().map(|copies| copies.frees).sum();
    let rest = groups.split_off(filter.limit().min(groups.len()));
    let answer = Duplicates {
        more: Rest {
            count: rest.len(),
            bytes: rest.iter().map(|copies| copies.frees).sum(),
        },
        groups,
        frees,
        scan: Scan::new(&listing),
    };
    show(how, &answer, print::duplicates)
}

fn show<T: Serialize>(
    how: &How,
    answer: &T,
    print: impl FnOnce(&T, &mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let mut out = anstream::stdout().lock();
    if how.json {
        serde_json::to_writer(&mut out, answer)?;
        return writeln!(out);
    }
    print(answer, &mut out)
}

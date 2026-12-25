//! The command line. Every command answers in text for people, and with --json for programs.
mod act;
mod browse;
mod pick;
mod print;
mod terminal;
mod why;

use crate::{
    advice::{Advice, Judge, Verdict, up_to},
    duplicates::Search,
    engine, git,
    hashes::Hashes,
    history,
    index::Listing,
    journal::Journal,
    kind::Kind,
    mac,
    report::{self, Copies, Duplicates, Rest, Scan},
    scan::{Progress, small_files},
    text::{days_ago, parse_ago, parse_bytes, parse_since},
};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueHint};
use serde::Serialize;
use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::{Duration, Instant},
};

/// An overview shouldn't wait longer than this for a better number.
const PATIENCE: Duration = Duration::from_secs(1);
/// What the overview compares with, in days.
const BEFORE: u32 = 7;

const HELP: &str = "\
\x1b[1;36mstrata\x1b[0m   See what takes space on your Mac
         strata [PATH]   or   strata COMMAND [OPTIONS]

\x1b[1mExplore\x1b[0m
  overview      Disk, largest items and what could go
  browse        Explore folders and choose what goes
  ls            List a folder by size
  find          Search by name, kind, size or age
  why           What needs a file and how to get it back
  changes       See what grew or shrank
  projects      Compare Git checkouts and build sizes
  duplicates    Find files with identical contents
  kinds         Break down space by file type
  open          Open the Mac app

\x1b[1mMake space\x1b[0m
  clean         Choose what goes to the Trash
  trash         Move specific paths to the Trash
  undo          Put back the last move
  empty         Delete what Strata moved for good

\x1b[1;36mstrata clean 20GB ~/Dev\x1b[0m   strata help clean
--json  Machine output    --fresh  Read everything again
-h  Help                  -V  Version";

const CLEAN_HELP: &str = "\
A size starts you with enough safe items, if available.
Space comes back after you empty the Trash. Shared files
count once, when the last copy goes.

Things that are alike are in one group. Space picks all of it.
Right shows what is in it, to pick one by one, and Left hides
that. a toggles safe items, / filters, Enter reviews and Esc
goes back. Only copies stay.

A pipe or --json shows a plan. With --yes, even in a pipe,
Strata moves the safe selection. Use strata undo to put it
back. The display limit never limits what moves.

  strata clean 20GB ~/Dev
  strata clean --idle 30d --json";

/// See what takes the space on your Mac, and what could go.
#[derive(Parser)]
#[command(name = "strata", version, max_term_width = 100, override_help = HELP)]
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
    Overview {
        /// Folders or drives [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
        /// Show this many of the largest things
        #[arg(short = 'n', long, value_name = "COUNT", default_value_t = 10)]
        limit: usize,
    },
    /// Explore folders and choose what goes to the Trash
    #[command(
        after_help = "Arrows or hjkl move and open folders. Use / to filter, s to sort,
Space to pick, a to pick all shown, r to review and u to put back.
Press f to show in Finder or q to quit. For a list, use strata ls."
    )]
    Browse {
        /// Where to start [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        path: Option<PathBuf>,
    },
    /// What is in a folder
    Ls {
        #[arg(default_value = ".", value_hint = ValueHint::DirPath)]
        path: PathBuf,
        #[command(flatten)]
        filter: Filter,
    },
    /// The largest things anywhere, by name, kind, size or age
    Find {
        /// Part of a name, or a whole one with `*` for anything
        name: Option<PathBuf>,
        /// Folders or drives [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
        /// Only this kind
        #[arg(long, value_name = "KIND")]
        kind: Option<Kind>,
        #[command(flatten)]
        filter: Filter,
    },
    /// What something is, what needs it, and what would happen without it
    Why {
        #[arg(default_value = ".", value_hint = ValueHint::AnyPath)]
        path: PathBuf,
    },
    /// Choose what goes to the Trash
    #[command(after_help = CLEAN_HELP)]
    Clean {
        /// How much space you need, such as 20GB, or where to look [default: the whole disk]
        #[arg(value_name = "SIZE|PATH", value_hint = ValueHint::DirPath)]
        wanted: Vec<PathBuf>,
        /// Move the safe selection to the Trash without asking
        #[arg(short, long)]
        yes: bool,
        #[command(flatten)]
        filter: Filter,
    },
    /// What takes more or less space than before
    Changes {
        /// Since when, such as 12h, 30d or 2026-12-01, or where to look [default: 7d]
        #[arg(value_name = "SINCE|PATH", value_hint = ValueHint::DirPath)]
        since: Vec<PathBuf>,
        /// Show this many
        #[arg(short = 'n', long, value_name = "COUNT", default_value_t = 20)]
        limit: usize,
    },
    /// Git repositories and worktrees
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
    Kinds {
        /// Folders or drives [default: the whole disk]
        #[arg(value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
    },
    /// Move files and folders to the Trash
    Trash {
        #[arg(required = true, value_hint = ValueHint::AnyPath)]
        paths: Vec<PathBuf>,
        /// Even when something in them is nowhere else, or still in use
        #[arg(short, long)]
        yes: bool,
    },
    /// Put back what Strata moved to the Trash last
    Undo,
    /// Delete for good what Strata moved to the Trash
    Empty {
        /// Don't ask first
        #[arg(short, long)]
        yes: bool,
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
    /// Limit the display only
    #[arg(short = 'n', long, value_name = "COUNT", default_value_t = 20)]
    limit: usize,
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
    if is_app(&arguments) {
        let paths = arguments.into_iter().skip(1);
        let paths = paths.filter(|path| Path::new(path).is_absolute());
        return Some(paths.map(PathBuf::from).collect());
    }
    if implied(&arguments) {
        arguments.insert(1, "overview".into());
    }
    let cli = Cli::parse_from(arguments);
    if let Command::Open { paths } = cli.command {
        return Some(paths.into_iter().map(absolute).collect());
    }
    let done = match answer(cli.command, &cli.how) {
        Ok(done) => done,
        // Whatever this was printed for has seen enough.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => true,
        Err(error) => {
            print::failed(&error, cli.how.json);
            false
        }
    };
    if !done {
        std::process::exit(1);
    }
    None
}

/// Whether Finder or `open` started this. They use the name of the app, and say no more than
/// which places to open.
fn is_app(arguments: &[OsString]) -> bool {
    let name = arguments.first().map(Path::new).and_then(Path::file_name);
    let place = |first: &OsString| {
        first.as_encoded_bytes().starts_with(b"-psn_") || Path::new(first).is_absolute()
    };
    name == Some(OsStr::new("Strata")) && arguments.get(1).is_none_or(place)
}

fn absolute(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

fn is_command(word: &OsStr) -> bool {
    let cli = Cli::command();
    word == "help"
        || cli
            .get_subcommands()
            .any(|command| command.get_name() == word)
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

/// `false` when some of it went wrong, and the answer says so.
fn answer(command: Command, how: &How) -> io::Result<bool> {
    match command {
        Command::Clean {
            wanted,
            yes,
            filter,
        } => return act::clean(wanted, yes, &filter, how),
        Command::Trash { paths, yes } => return act::trash(&paths, yes, how),
        Command::Undo => return act::undo(how),
        Command::Empty { yes } => return act::empty(yes, how),
        Command::Overview { paths, limit } => overview(&paths, limit, how),
        Command::Browse { path } => browse::browse(path.as_slice(), how),
        Command::Why { path } => why::why(&path, how),
        Command::Ls { path, filter } => ls(path, &filter, how),
        Command::Find {
            mut name,
            mut paths,
            kind,
            filter,
        } => {
            // Names can't have a slash, so this is where to look.
            let place = |path: &mut PathBuf| {
                let slash = path.as_os_str().as_encoded_bytes().contains(&b'/');
                slash || path.file_name().is_none()
            };
            paths.splice(..0, name.take_if(place));
            let listing = look(&paths, how, None)?;
            let fits = filter.fits(&listing);
            let fits = |id: u32| fits(id) && kind.is_none_or(|kind| listing[id].kind == kind);
            let name = name.as_deref().map(Path::to_string_lossy);
            let ids = report::find(&listing, name.as_deref(), fits);
            show(how, &report::list(&listing, ids, filter.limit), print::list)
        }
        Command::Changes { since, limit } => changes(since, limit, how),
        Command::Projects { paths, filter } => {
            let listing = look(&paths, how, None)?;
            let fits = filter.fits(&listing);
            let projects = report::projects(&listing, filter.limit, git::branch, fits);
            show(how, &projects, print::projects)
        }
        Command::Duplicates { paths, filter } => duplicates(&paths, &filter, how),
        Command::Kinds { paths } => {
            let listing = look(&paths, how, None)?;
            show(how, report::kinds(&listing).as_slice(), print::kinds)
        }
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "strata", &mut io::stdout());
            Ok(())
        }
        Command::Open { .. } => unreachable!("a window"),
    }?;
    Ok(true)
}

/// Reads these places, or the whole disk, and shows how that goes.
fn look(paths: &[PathBuf], how: &How, shortest: Option<u64>) -> io::Result<Listing> {
    let whole = [PathBuf::from("/")];
    let paths = if paths.is_empty() { &whole } else { paths };
    if how.fresh {
        Judge::forget();
    }
    let progress = Arc::<Progress>::default();
    let index = print::waiting("Reading", &progress.items, || {
        engine::look(paths, how.fresh, shortest, &progress)
    });
    let index = index.map_err(io::Error::other)?;
    if index.is_empty() {
        let (path, reason) = &index.errors[0];
        return Err(io::Error::other(format!("{}: {reason}", path.display())));
    }
    if !how.json && !index.errors.is_empty() {
        print::skipped(index.errors.len());
    }
    Ok(Listing::new(Arc::new(index)))
}

/// Everything that could go. The first time, Git has to look at every checkout.
fn judged(judge: &Judge) -> Vec<Advice> {
    print::waiting("Checking", &AtomicU64::default(), || judge.all())
}

/// Lists the small files in a folder too, which the index only counts.
fn open(listing: &mut Listing, folder: u32) -> io::Result<()> {
    if listing.outdated(folder) {
        let small = small_files(listing, folder)?;
        let _ = listing.show(small);
    }
    Ok(())
}

fn overview(paths: &[PathBuf], limit: usize, how: &How) -> io::Result<()> {
    let listing = look(paths, how, None)?;
    let judge = Judge::new(&listing, None);
    let advice = judged(&judge);
    let seen = AtomicU64::default();
    let weigh = |worst| {
        let until = Instant::now() + PATIENCE;
        judge.weigh(up_to(worst, &advice), &seen, &|| Instant::now() > until)
    };
    let weights = print::waiting("Weighing", &seen, || {
        weigh(Verdict::Check).or_else(|| weigh(Verdict::Safe))
    });
    let before = history::before(days_ago(BEFORE), &listing);
    let trashed = Journal::open().map(|journal| journal.all());
    let trashed = trashed.unwrap_or_default();
    let overview = report::overview(
        &listing,
        &advice,
        &weights.unwrap_or_default(),
        before.as_ref(),
        &trashed,
        limit,
    );
    show(how, &overview, print::overview)
}

fn ls(path: PathBuf, filter: &Filter, how: &How) -> io::Result<()> {
    if path.is_file() {
        let path = path.display();
        let message = format!("{path} is a file. Try: strata why {path}");
        return Err(io::Error::other(message));
    }
    let mut listing = look(&[path], how, None)?;
    let folder = listing.roots[0];
    open(&mut listing, folder)?;
    let ids = report::contents(&listing, folder, filter.fits(&listing));
    show(how, &report::list(&listing, ids, filter.limit), print::list)
}

fn changes(mut paths: Vec<PathBuf>, limit: usize, how: &How) -> io::Result<()> {
    let first = paths.first().filter(|path| !path.exists());
    let since = first.and_then(|text| parse_since(text.to_str()?));
    if since.is_some() {
        paths.remove(0);
    }
    let since = since.unwrap_or_else(|| days_ago(BEFORE));
    let listing = look(&paths, how, None)?;
    let before = history::before(since, &listing);
    let changes = report::changes(&listing, before.as_ref(), since, limit);
    show(how, &changes, print::changes)
}

fn duplicates(paths: &[PathBuf], filter: &Filter, how: &How) -> io::Result<()> {
    let min = filter.min.unwrap_or(1_000_000).max(1);
    let listing = look(paths, how, Some(min))?;
    let search = Search {
        hashes: Hashes::open(),
        ..Default::default()
    };
    let mut files = listing.candidates(min..u64::MAX);
    let fits = filter.fits(&listing);
    files.retain(|&(_, id)| fits(id));
    let groups = Mutex::new(vec![]);
    print::waiting("Comparing", &search.checked, || {
        search.run(
            files,
            |id| listing.path(id),
            |group| groups.lock().unwrap().push(group),
        )
    });
    let groups = groups.into_inner().unwrap().into_iter();
    let copies = groups.map(|mut ids| {
        ids.sort_by_cached_key(|&id| mac::added(&listing.path(id)));
        Copies {
            bytes: listing[ids[0]].bytes,
            frees: listing.extra(&ids),
            paths: ids
                .iter()
                .map(|&id| crate::text::visible(&listing.path(id)))
                .collect(),
        }
    });
    let mut groups: Vec<_> = copies.filter(|copies| copies.frees > 0).collect();
    groups.sort_unstable_by(|a, b| (b.frees, &a.paths).cmp(&(a.frees, &b.paths)));
    let frees = groups.iter().map(|copies| copies.frees).sum();
    let rest = groups.split_off(filter.limit.min(groups.len()));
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

fn show<T: Serialize + ?Sized>(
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

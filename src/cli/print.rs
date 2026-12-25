//! How answers look in a terminal.
use super::report::{
    Acted, Changes, Clean, Duplicates, Item, List, Overview, Projects, Rest, Suggestions, Usage,
    Why,
};
use crate::{
    advice::Verdict,
    journal::Trashed,
    text::{bytes, count, place, when},
};
use std::{
    io::{self, IsTerminal, Write},
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::Duration,
};

/// Says how far something is, for as long as it takes. Quick things say nothing.
pub fn waiting<T>(doing: &str, done: &AtomicU64, work: impl FnOnce() -> T) -> T {
    if !io::stderr().is_terminal() {
        return work();
    }
    let (finish, finished) = mpsc::channel::<()>();
    thread::scope(|scope| {
        scope.spawn(move || {
            let mut wait = Duration::from_millis(300);
            while finished.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
                eprint!("\r\x1b[K{doing}… {}", count(done.load(Relaxed)));
                wait = Duration::from_millis(80);
            }
            eprint!("\r\x1b[K");
        });
        let result = work();
        drop(finish);
        result
    })
}

pub fn failed(error: &io::Error, json: bool) {
    if json {
        println!("{}", serde_json::json!({ "error": error.to_string() }));
    } else {
        eprintln!("strata: {error}");
    }
}

fn item(item: &Item, out: &mut dyn Write) -> io::Result<()> {
    let what = item.what.unwrap_or_default();
    let changed = when(item.changed);
    let (size, path) = (bytes(item.bytes), place(&item.path));
    writeln!(out, "{size:>9}  {path}  {what}  {changed}")
}

fn more(rest: &Rest, out: &mut dyn Write) -> io::Result<()> {
    if rest.count > 0 {
        writeln!(out, "{:>9}  in {} more", bytes(rest.bytes), rest.count)?;
    }
    Ok(())
}

pub fn overview(answer: &Overview, out: &mut dyn Write) -> io::Result<()> {
    if let Some(disk) = &answer.disk {
        writeln!(out, "{} free of {}", bytes(disk.free), bytes(disk.capacity))?;
    }
    kinds(&answer.kinds, out)?;
    for largest in &answer.largest {
        item(largest, out)?;
    }
    if let Some(since) = &answer.changes {
        let more = if since.by < 0 { "less" } else { "more" };
        writeln!(
            out,
            "{} {more} than {}",
            bytes(since.by.unsigned_abs()),
            when(since.since)
        )?;
    }
    if answer.trash.count > 0 {
        writeln!(
            out,
            "{} in the Trash: strata empty",
            bytes(answer.trash.bytes)
        )?;
    }
    let clean = &answer.clean;
    let frees = clean.frees.unwrap_or(clean.safe.bytes);
    writeln!(out, "{} could go: strata clean", bytes(frees))
}

pub fn kinds(kinds: &Vec<Usage>, out: &mut dyn Write) -> io::Result<()> {
    for usage in kinds {
        writeln!(out, "{:>9}  {}", bytes(usage.bytes), usage.kind.name())?;
    }
    Ok(())
}

pub fn list(answer: &List, out: &mut dyn Write) -> io::Result<()> {
    for found in &answer.items {
        item(found, out)?;
    }
    more(&answer.more, out)
}

pub fn projects(answer: &Projects, out: &mut dyn Write) -> io::Result<()> {
    for project in &answer.items {
        item(&project.item, out)?;
    }
    more(&answer.more, out)
}

pub fn clean(answer: &Clean, out: &mut dyn Write) -> io::Result<()> {
    let mut group = |name: &str, group: &Suggestions| {
        writeln!(out, "{name}")?;
        for found in &group.items {
            let size = bytes(found.frees.unwrap_or(found.item.bytes));
            let path = place(&found.item.path);
            writeln!(out, "{size:>9}  {path}  {}", found.advice.why)?;
        }
        more(&group.more, out)
    };
    group(Verdict::Safe.name(), &answer.safe)?;
    group(Verdict::Check.name(), &answer.check)?;
    group(Verdict::OnlyCopy.name(), &answer.only_copy)?;
    writeln!(
        out,
        "{} come back when everything safe goes",
        bytes(answer.frees)
    )
}

pub fn why(answer: &Why, out: &mut dyn Write) -> io::Result<()> {
    item(&answer.item, out)?;
    let verdict = answer.advice.verdict.name();
    writeln!(out, "{verdict}: {}", answer.advice.why)?;
    if let Some(frees) = answer.frees {
        writeln!(out, "Gives back {}", bytes(frees))?;
    }
    if let Some(back) = &answer.advice.back {
        writeln!(out, "Get it back with {back}")?;
    }
    for inside in &answer.largest {
        item(inside, out)?;
    }
    Ok(())
}

pub fn changes(answer: &Changes, out: &mut dyn Write) -> io::Result<()> {
    let sign = |by: i64| if by < 0 { "-" } else { "+" };
    let by = answer.since.by;
    let since = when(answer.since.since);
    writeln!(
        out,
        "{}{} since {since}",
        sign(by),
        bytes(by.unsigned_abs())
    )?;
    for found in &answer.items {
        let size = format!("{}{}", sign(found.by), bytes(found.by.unsigned_abs()));
        writeln!(out, "{size:>10}  {}", place(&found.path))?;
    }
    more(&answer.more, out)
}

pub fn moved(answer: &Acted, out: &mut dyn Write) -> io::Result<()> {
    acted("Moved to the Trash", answer, out)
}

pub fn undone(answer: &Acted, out: &mut dyn Write) -> io::Result<()> {
    acted("Put back", answer, out)
}

pub fn emptied(answer: &Acted, out: &mut dyn Write) -> io::Result<()> {
    acted("Deleted", answer, out)
}

fn acted(what: &str, answer: &Acted, out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "{what}: {}", answer.done.len())?;
    if let Some(frees) = answer.frees {
        writeln!(out, "{} back", bytes(frees))?;
    }
    for failed in &answer.failed {
        writeln!(out, "{}: {}", place(&failed.path), failed.reason)?;
    }
    Ok(())
}

/// Shows why someone may want to keep these.
pub fn doubts(found: &[&Why]) -> io::Result<()> {
    let mut out = anstream::stderr().lock();
    for found in found {
        let path = place(&found.item.path);
        writeln!(out, "{path}: {}", found.advice.why)?;
    }
    Ok(())
}

/// Shows what is about to be deleted for good.
pub fn trashed(items: &[Trashed]) -> io::Result<()> {
    let mut out = anstream::stderr().lock();
    for item in items {
        writeln!(out, "{:>9}  {}", bytes(item.frees), place(&item.from))?;
    }
    Ok(())
}

/// Asks a question that Enter answers with no.
pub fn agreed(question: &str) -> io::Result<bool> {
    let mut out = anstream::stderr().lock();
    write!(out, "{question} [y/N] ")?;
    out.flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

pub fn duplicates(answer: &Duplicates, out: &mut dyn Write) -> io::Result<()> {
    for copies in &answer.groups {
        writeln!(
            out,
            "{:>9}  {} copies",
            bytes(copies.frees),
            copies.paths.len()
        )?;
        for path in &copies.paths {
            writeln!(out, "           {}", place(path))?;
        }
    }
    more(&answer.more, out)
}

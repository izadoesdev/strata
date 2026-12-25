//! How answers look in a terminal.
use crate::{
    advice::Verdict,
    report::{Clean, Duplicates, Item, List, Overview, Projects, Rest, Usage},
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
    for found in &answer.items {
        let mark = match found.verdict {
            Verdict::Safe => "✓",
            Verdict::Check => "?",
            Verdict::OnlyCopy => "!",
        };
        let size = bytes(found.frees.unwrap_or(found.item.bytes));
        let path = place(&found.item.path);
        writeln!(out, "{mark} {size:>9}  {path}  {}", found.why)?;
    }
    writeln!(
        out,
        "{} come back when everything safe goes",
        bytes(answer.frees)
    )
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

//! Terminal answers. Keep the path last so pipes can read the same columns at any width.
use super::{
    report::{
        Acted, Changes, Clean, Duplicates, Item, List, Overview, Projects, Rest, Scan, Usage, Why,
    },
    terminal::{Ink::*, Page, dumb},
};
use crate::{
    advice::{Advice, Verdict},
    journal::Trashed,
    text::{age, bytes, count, when},
};
use std::{
    io::{self, IsTerminal, Write},
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// The sender also goes away if the work panics. Quick commands never touch stderr.
pub fn waiting<T>(doing: &str, done: &AtomicU64, work: impl FnOnce() -> T) -> T {
    if !io::stderr().is_terminal() || dumb() {
        return work();
    }
    thread::scope(|scope| {
        let (finish, finished) = mpsc::channel::<()>();
        let start = Instant::now();
        scope.spawn(move || {
            let mut wait = Duration::from_millis(300);
            let mut shown = false;
            while finished.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
                let elapsed = start.elapsed().as_secs_f32();
                let n = done.load(Relaxed);
                let mut page = Page::new(true);
                let mut row = page.row();
                row.add(Accent, doing);
                if n > 0 {
                    let unit = if doing == "Reading" { "items" } else { "files" };
                    row.text(format!("  {} {unit}", count(n)));
                }
                row.add(Quiet, format!("  {elapsed:.1}s"));
                eprint!("\r\x1b[K{}", page.lines[0]);
                shown = true;
                wait = Duration::from_millis(100);
            }
            if shown {
                eprint!("\r\x1b[K");
            }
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
        let mut page = Page::new(io::stderr().is_terminal());
        page.note("strata  ", &error.to_string(), Danger);
        let _ = page.write(&mut io::stderr().lock());
    }
}

pub fn skipped(n: usize) {
    let mut page = Page::new(io::stderr().is_terminal());
    let message = format!(
        "Skipped {n}. Totals may be low. Give your terminal Full Disk Access in System Settings > Privacy & Security."
    );
    page.note("", &message, Caution);
    let _ = page.write(&mut io::stderr().lock());
}

fn files(n: u64) -> String {
    format!("{} file{}", count(n), if n == 1 { "" } else { "s" })
}

fn base(scan: &Scan) -> Option<&Path> {
    match scan.places.as_slice() {
        [path] if path.parent().is_some() => Some(path),
        _ => None,
    }
}

fn scope(page: &mut Page, scan: &Scan) {
    let names: Vec<_> = scan.places.iter().map(|path| page.path(path)).collect();
    page.row()
        .add(Accent, bytes(scan.bytes))
        .add(Quiet, format!("  {}  ", files(scan.files)))
        .add(Bold, names.join(", "));
}

fn more(page: &mut Page, rest: &Rest) {
    if rest.count > 0 {
        page.row().add(
            Quiet,
            format!("{:>9}  in {} more", bytes(rest.bytes), rest.count),
        );
    }
}

fn bar(size: u64, largest: u64, width: usize) -> String {
    let ratio = size as f64 / largest.max(1) as f64;
    let cells = (ratio * width as f64).round() as usize;
    "▰".repeat(cells.max(usize::from(size > 0)).min(width))
}

fn items(page: &mut Page, heading: &str, items: &[Item], folder: Option<&Path>) {
    if items.is_empty() {
        return;
    }
    let bars = if page.pipe || page.width < 76 {
        0
    } else {
        (page.width / 9).min(16)
    };
    let kind = if page.width >= 88 { 22 } else { 16 };
    let largest = items[0].bytes;
    page.row()
        .cell(Bold, heading, 11 + bars)
        .cell(Quiet, "Changed", 11)
        .cell(Quiet, "Kind", kind)
        .add(Quiet, "Path");
    for item in items {
        let relative = folder
            .filter(|_| !page.pipe)
            .and_then(|base| item.path.strip_prefix(base).ok());
        let path = match relative {
            Some(name) if !name.as_os_str().is_empty() => name.to_string_lossy().into_owned(),
            _ => page.path(&item.path),
        };
        let size = bytes(item.bytes);
        let mark = if item.incomplete { "+" } else { " " };
        let mut row = page.row();
        row.add(Bold, format!("{size:>8}{mark}  "));
        if bars > 0 {
            row.cell(Kind(item.kind), &bar(item.bytes, largest, bars - 2), bars);
        }
        row.cell(Quiet, &age(item.changed), 11)
            .cell(
                Plain,
                item.what
                    .filter(|name| name.len() + 2 <= kind)
                    .unwrap_or(item.kind.name()),
                kind,
            )
            .text(path);
    }
}

fn delta(by: i64) -> String {
    let sign = match by.cmp(&0) {
        std::cmp::Ordering::Less => "-",
        std::cmp::Ordering::Greater => "+",
        _ => "",
    };
    format!("{sign}{}", bytes(by.unsigned_abs()))
}

fn overview_page(page: &mut Page, answer: &Overview) {
    if let Some(disk) = &answer.disk {
        let used = disk.capacity.saturating_sub(disk.free);
        page.title("Disk")
            .text(format!(
                "   {} used of {}   ",
                bytes(used),
                bytes(disk.capacity)
            ))
            .add(Accent, format!("{} free", bytes(disk.free)));
        if !page.pipe && disk.capacity > 0 {
            let width = page.width.min(120);
            let filled = (width as f64 * used as f64 / disk.capacity as f64).round() as usize;
            page.row()
                .add(Accent, "━".repeat(filled))
                .add(Quiet, "─".repeat(width - filled));
        }
    }
    scope(page, &answer.scan);
    if let Some(since) = &answer.changes {
        page.title(&delta(since.by))
            .text(format!(" since {}", when(since.since)))
            .add(Quiet, "   strata changes");
    } else {
        page.row().add(
            Quiet,
            "No earlier scan yet. Try strata changes for new files.",
        );
    }
    if page.pipe {
        for usage in &answer.kinds {
            page.row()
                .text(format!("{:>9}  {}", bytes(usage.bytes), usage.kind.name()));
        }
    } else if !answer.kinds.is_empty() {
        page.row();
        let columns = (page.width / 29).clamp(2, 4);
        let width = page.width / columns;
        for group in answer.kinds.chunks(columns) {
            let mut row = page.row();
            for usage in group {
                row.add(Kind(usage.kind), "■ ")
                    .add(Bold, format!("{:>8}  ", bytes(usage.bytes)))
                    .cell(Plain, usage.kind.name(), width.saturating_sub(12));
            }
        }
    }
    page.row();
    items(page, "Largest", &answer.largest, base(&answer.scan));
    page.row();
    let clean = &answer.clean;
    let safe = Verdict::Safe.name();
    let summary = match clean.frees {
        Some(n) => format!("{} back after emptying the Trash", bytes(n)),
        None => format!("{} on disk, checking takes longer", bytes(clean.safe.bytes)),
    };
    page.row()
        .add(Good, format!("{safe}  {}", clean.safe.count))
        .text(format!("   {summary}"));
    if clean.check.count + clean.only_copy.count > 0 {
        page.row()
            .add(
                Caution,
                format!("{}  {}", Verdict::Check.name(), clean.check.count),
            )
            .text(format!(
                "   {}  {}",
                Verdict::OnlyCopy.name(),
                clean.only_copy.count
            ));
    }
    if answer.trash.count > 0 {
        page.title("Trash")
            .text(format!("  {} from Strata   ", bytes(answer.trash.bytes)))
            .add(Accent, "strata undo");
    }
    if clean.safe.count + clean.check.count > 0 {
        page.row()
            .add(Accent, "strata clean")
            .text("   Choose what goes to the Trash");
    } else {
        page.row()
            .add(Accent, "strata find")
            .text("   See the largest files");
    }
}

pub fn overview(answer: &Overview, out: &mut dyn Write) -> io::Result<()> {
    let mut page = Page::stdout();
    overview_page(&mut page, answer);
    page.write(out)
}

pub fn kinds(kinds: &[Usage], out: &mut dyn Write) -> io::Result<()> {
    let mut page = Page::stdout();
    let total = kinds.iter().map(|usage| usage.bytes).sum::<u64>();
    page.title(&bytes(total))
        .text(" across all kinds")
        .add(Quiet, "   Use with strata find --kind");
    let width = (page.width.saturating_sub(51)).clamp(6, 64);
    for usage in kinds {
        let portion = 100. * usage.bytes as f64 / total.max(1) as f64;
        let pipe = page.pipe;
        let mut row = page.row();
        row.add(Bold, format!("{:>9}  ", bytes(usage.bytes)))
            .add(Quiet, format!("{portion:5.1}%  "));
        if !pipe {
            row.cell(
                Kind(usage.kind),
                &bar(usage.bytes, kinds[0].bytes, width),
                width + 2,
            );
        }
        row.cell(Plain, usage.kind.name(), 16)
            .add(Quiet, usage.kind.word());
    }
    page.write(out)
}

pub fn list(answer: &List, out: &mut dyn Write) -> io::Result<()> {
    let mut page = Page::stdout();
    scope(&mut page, &answer.scan);
    if answer.items.is_empty() && answer.more.count == 0 {
        page.title("Nothing matched.");
    }
    items(&mut page, "     Size", &answer.items, base(&answer.scan));
    more(&mut page, &answer.more);
    page.write(out)
}

pub fn projects(answer: &Projects, out: &mut dyn Write) -> io::Result<()> {
    let mut page = Page::stdout();
    let total = answer.items.len() + answer.more.count;
    page.title(&format!("{total} Git checkouts"))
        .add(Quiet, "   Built includes dependencies");
    let wide = page.width >= 84;
    for project in &answer.items {
        let item = &project.item;
        let path = page.path(&item.path);
        let kind = if project.worktree { "tree" } else { "repo" };
        let branch = project.branch.as_deref().unwrap_or("unknown");
        let mut row = page.row();
        row.add(Bold, format!("{:>9}  ", bytes(item.bytes)))
            .text(format!("{:>8} built  ", bytes(project.made_bytes)))
            .add(Quiet, format!("{kind}  "));
        if wide {
            row.cell(Quiet, &age(item.changed), 11)
                .cell(Accent, branch, 16)
                .text("  ");
        }
        row.text(path);
        if !wide {
            page.row()
                .add(Quiet, format!("           {}   ", age(item.changed)))
                .add(Accent, branch);
        }
    }
    more(&mut page, &answer.more);
    page.write(out)
}

fn instructions(page: &mut Page, advice: &Advice) {
    if let Some(tool) = advice.tool {
        page.note("  Clean with   ", tool, Accent);
    }
    if let Some(back) = &advice.back {
        page.note("  Get it back  ", back, Accent);
    }
}

pub fn clean(answer: &Clean, out: &mut dyn Write) -> io::Result<()> {
    let mut page = Page::stdout();
    page.title("Plan").text("   Nothing moved");
    if answer.safe.items.is_empty() && answer.safe.more.count == 0 {
        page.row().text("No safe items selected.");
    }
    page.row()
        .add(Good, bytes(answer.frees))
        .text(" back after emptying the Trash");
    if let Some(wanted) = answer.wanted {
        let short = wanted.saturating_sub(answer.frees);
        let mut row = page.title("Goal");
        row.text(format!("   {}", bytes(wanted)));
        if short > 0 {
            row.add(Caution, format!("   {} short", bytes(short)));
        }
    }
    for (verdict, group) in [
        (Verdict::Safe, &answer.safe),
        (Verdict::Check, &answer.check),
        (Verdict::OnlyCopy, &answer.only_copy),
    ] {
        let n = group.items.len() + group.more.count;
        if n == 0 {
            continue;
        }
        page.row();
        let action = if verdict == Verdict::Safe {
            "selected"
        } else {
            "kept"
        };
        page.row()
            .add(verdict.into(), verdict.name())
            .text(format!("   {n} {action}"));
        for found in &group.items {
            let path = page.path(&found.item.path);
            let amount = match found.frees {
                Some(n) => format!("{:>8} back", bytes(n)),
                None => format!("{:>8} size", bytes(found.item.bytes)),
            };
            page.title(&amount).text("   ").text(path);
            page.note("  ", &found.advice.why, Plain);
            instructions(&mut page, &found.advice);
        }
        if group.more.count > 0 {
            page.row().add(
                Quiet,
                format!(
                    "  {} more   {} on disk",
                    group.more.count,
                    bytes(group.more.bytes)
                ),
            );
        }
    }
    page.write(out)
}

pub fn why(answer: &Why, out: &mut dyn Write) -> io::Result<()> {
    let mut page = Page::stdout();
    let item = &answer.item;
    let path = page.path(&item.path);
    page.title(&path);
    let label = item.what.unwrap_or(item.kind.name());
    let amount = if item.incomplete { "at least " } else { "" };
    page.row()
        .add(Accent, format!("{amount}{}", bytes(item.bytes)))
        .add(Quiet, format!("   {}   ", files(item.files)))
        .text(label);
    page.row();
    let verdict = answer.advice.verdict;
    page.row().add(verdict.into(), verdict.name());
    page.note("  ", &answer.advice.why, Plain);
    if let Some(frees) = answer.frees {
        page.row()
            .add(Quiet, "  Space back   ")
            .add(Bold, bytes(frees))
            .text(" after emptying the Trash");
    }
    instructions(&mut page, &answer.advice);
    page.row();
    if let Some(who) = &answer.used_by {
        page.note("  In use by    ", who, Caution);
    }
    if let Some(part) = &answer.part_of {
        let path = page.path(&part.path);
        page.row().add(Quiet, "  Part of      ").text(path);
        if let Some(what) = part.what {
            page.note("               ", what, Plain);
        }
    }
    if let Some(project) = &answer.project {
        let path = page.path(project);
        page.row().add(Quiet, "  Project      ").text(path);
    }
    if let Some(source) = &answer.source {
        page.row().add(Quiet, "  Download     ").text(source);
    }
    page.row()
        .add(Quiet, "  Changed      ")
        .text(age(item.changed));
    if item.created != 0 {
        page.row()
            .add(Quiet, "  Created      ")
            .text(age(item.created));
    }
    if !answer.largest.is_empty() {
        page.row();
        items(&mut page, "Inside", &answer.largest, Some(&item.path));
    }
    page.write(out)
}

pub fn changes(answer: &Changes, out: &mut dyn Write) -> io::Result<()> {
    let mut page = Page::stdout();
    let since = &answer.since;
    let label = if since.remembered {
        "since"
    } else {
        "created since"
    };
    let start = if since.since > crate::text::days_ago(1) {
        age(since.since).to_lowercase()
    } else {
        when(since.since)
    };
    page.title(&delta(since.by))
        .text(format!(" {label} {start}"));
    if !since.remembered {
        page.row()
            .add(Quiet, "No earlier scan. Only new files are counted.");
    }
    let wide = page.width >= 85;
    if !answer.items.is_empty() {
        let mut row = page.row();
        row.add(Quiet, "    Change  ");
        if since.remembered {
            row.add(Quiet, "  Before       Now  ");
        }
        if wide {
            row.cell(Quiet, "Kind", 20);
        }
        row.add(Quiet, "Path");
    }
    for found in &answer.items {
        let path = page.path(&found.path);
        let mut row = page.row();
        let ink = if found.by < 0 { Good } else { Caution };
        row.add(ink, format!("{:>10}  ", delta(found.by)));
        if since.remembered {
            row.text(format!(
                "{:>8}  {:>8}  ",
                bytes(found.before),
                bytes(found.after)
            ));
        }
        if wide {
            row.cell(Quiet, found.what.unwrap_or(found.kind.name()), 18)
                .text("  ");
        }
        row.text(path);
    }
    if answer.more.count > 0 {
        page.row()
            .add(Quiet, format!("{} more changes", answer.more.count));
    }
    page.write(out)
}

pub fn duplicates(answer: &Duplicates, out: &mut dyn Write) -> io::Result<()> {
    let mut page = Page::stdout();
    if answer.groups.is_empty() && answer.more.count == 0 {
        page.title("No extra copies found.");
    } else {
        page.title(&bytes(answer.frees))
            .text(" back if you keep one of each");
    }
    for copies in &answer.groups {
        page.row();
        page.row()
            .add(Accent, format!("{} back", bytes(copies.frees)))
            .text(format!(
                "   {} copies of {} each",
                copies.paths.len(),
                bytes(copies.bytes)
            ));
        for path in &copies.paths {
            let path = page.path(path);
            page.row().text("  ").text(path);
        }
    }
    more(&mut page, &answer.more);
    page.write(out)
}

pub fn moved(answer: &Acted, out: &mut dyn Write) -> io::Result<()> {
    let mut page = acted("Moved to the Trash", answer);
    if !answer.done.is_empty() {
        if let Some(frees) = answer.frees {
            page.row()
                .add(Good, bytes(frees))
                .text(" back after emptying the Trash");
        }
        page.row()
            .add(Accent, "strata undo")
            .text("    Put these back");
        page.row()
            .add(Accent, "strata empty")
            .text("   Delete everything Strata moved for good");
    }
    page.write(out)
}

pub fn undone(answer: &Acted, out: &mut dyn Write) -> io::Result<()> {
    acted("Put back", answer).write(out)
}

pub fn emptied(answer: &Acted, out: &mut dyn Write) -> io::Result<()> {
    let mut page = acted("Deleted for good", answer);
    if let Some(frees) = answer.frees
        && !answer.done.is_empty()
    {
        page.row().add(Good, format!("{} back", bytes(frees)));
    }
    page.write(out)
}

fn acted(what: &str, answer: &Acted) -> Page {
    let mut page = Page::stdout();
    page.title(what).text(format!("   {}", answer.done.len()));
    for path in &answer.done {
        let path = page.path(path);
        page.row().text("  ").text(path);
    }
    for failed in &answer.failed {
        let path = page.path(&failed.path);
        page.row().add(Danger, "Failed   ").text(path);
        page.note("  ", &failed.reason, Plain);
    }
    page
}

pub fn doubts(found: &[&Why]) -> io::Result<()> {
    let mut page = Page::new(io::stderr().is_terminal());
    for found in found {
        let path = page.path(&found.item.path);
        let verdict = found.advice.verdict;
        page.row()
            .add(verdict.into(), verdict.name())
            .text("   ")
            .text(path);
        page.note("  ", &found.advice.why, Plain);
    }
    page.write(&mut io::stderr().lock())
}

pub fn trashed(items: &[Trashed]) -> io::Result<()> {
    let mut page = Page::new(io::stderr().is_terminal());
    for item in items {
        let path = page.path(&item.from);
        page.title(&format!("{:>9}  ", bytes(item.frees)))
            .text(path);
    }
    page.write(&mut io::stderr().lock())
}

/// Enter always means no.
pub fn agreed(question: &str) -> io::Result<bool> {
    let mut out = io::stderr().lock();
    write!(out, "{question} [y/N] ")?;
    out.flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

#[test]
fn a_whole_disk_fits_in_narrow_and_wide_terminals() {
    use crate::{cli::report, demo, index::Listing};
    use unicode_width::UnicodeWidthStr;

    let listing = Listing::new(demo::disk().0);
    let mut answer = report::overview(&listing, &[], Some(0), None, &[], 10);
    answer.largest[0].path = format!("/Users/sam/{}/out.zip", "日本語".repeat(100)).into();
    for width in [60, 64, 76, 80, 90, 100, 120, 200] {
        let mut page = Page::plain(width);
        overview_page(&mut page, &answer);
        assert!(page.lines.iter().all(|line| line.width() <= width));
        assert!(page.lines.iter().any(|line| line.ends_with("out.zip")));
    }
}

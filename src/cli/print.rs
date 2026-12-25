//! Terminal answers. Keep the path last so pipes can read the same columns at any width.
use super::terminal::{
    Ink::{self, *},
    Page, dumb,
};
use crate::{
    advice::{Advice, Verdict},
    journal::Trashed,
    report::{
        Acted, Chances, Changes, Clean, Duplicates, Group, Item, List, Overview, Projects, Rest,
        Scan, Sort, Suggestions, Usage, Why,
    },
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
use unicode_width::UnicodeWidthStr;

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
    let message = format!("Skipped {n}. Totals may be low.");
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

pub(super) fn bar(size: u64, largest: u64, width: usize) -> String {
    let ratio = size as f64 / largest.max(1) as f64;
    let cells = (ratio * width as f64).round() as usize;
    "▰".repeat(cells.max(usize::from(size > 0)).min(width))
}

pub(super) fn label(
    kind: crate::kind::Kind,
    what: Option<&'static str>,
    folder: bool,
    room: usize,
) -> &'static str {
    let fallback = if folder && kind == crate::kind::Kind::Other {
        "Folder"
    } else {
        kind.name()
    };
    what.filter(|name| name.width() <= room).unwrap_or(fallback)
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
    let available = page.width.saturating_sub(22 + bars + 16).max(14);
    let room = if page.pipe { usize::MAX } else { available };
    let label = |item: &Item| label(item.kind, item.what, item.folder, room);
    let kind = items
        .iter()
        .map(|item| label(item).width())
        .max()
        .unwrap_or(0)
        .max(4)
        + 2;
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
            .cell(Plain, label(item), kind)
            .text(path);
    }
}

/// What comes back when something goes. Until that is known, it is no more than its size.
pub(super) fn back(frees: Option<u64>, size: u64) -> String {
    match frees {
        Some(frees) => bytes(frees),
        None => format!("≤{}", bytes(size)),
    }
}

/// What people read above things that were judged alike. Strata leaves those with a command of
/// their own to that command.
pub(super) fn standing(verdict: Verdict, tool: bool) -> (Ink, &'static str) {
    let standing = crate::report::Standing::new(verdict, tool);
    (standing.0.map_or(Plain, Into::into), standing.name())
}

/// One line for each verdict, with as many of its groups as there is room for.
fn chances(page: &mut Page, clean: &Chances) {
    page.row()
        .cell(Bold, "What could go", 13)
        .add(Quiet, "     Back");
    for (verdict, tool, chance) in [
        (Verdict::Safe, false, &clean.safe),
        (Verdict::Unknown, false, &clean.unknown),
        (Verdict::Check, false, &clean.check),
        (Verdict::Check, true, &clean.tools),
        (Verdict::OnlyCopy, false, &clean.only_copy),
    ] {
        if chance.count == 0 {
            continue;
        }
        let (ink, name) = standing(verdict, tool);
        // Neither of these goes, so there is only what they take.
        let stays = crate::report::Standing::new(verdict, tool).stays();
        let amount = |frees, size| {
            if stays {
                bytes(size)
            } else {
                back(frees, size)
            }
        };
        let total = format!("{:>9}  ", amount(chance.frees, chance.bytes));
        let about = match (tool, stays) {
            (true, _) => "on disk: ",
            (_, true) => "has to stay: ",
            _ => "",
        };
        let mut left = if page.pipe { usize::MAX } else { page.width };
        left = left.saturating_sub(13 + total.width() + about.width());
        let mut row = page.row();
        row.cell(ink, name, 13)
            .add(if stays { Quiet } else { Bold }, &total)
            .add(Quiet, about);
        let groups: Vec<_> = clean
            .groups
            .iter()
            .filter(|group| (group.verdict, group.sort == Sort::Tools) == (verdict, tool))
            .map(|group| (&group.name, amount(group.frees, group.bytes)))
            .collect();
        for (i, (name, amount)) in groups.iter().enumerate() {
            let comma = if i > 0 { ", " } else { "" };
            let more = format!(", {} more", groups.len() - i);
            let width = comma.width() + name.width() + 1 + amount.width();
            let rest = if i + 1 < groups.len() {
                more.width()
            } else {
                0
            };
            if i > 0 && width + rest > left {
                row.add(Quiet, more);
                break;
            }
            row.add(Quiet, comma).text(*name);
            if groups.len() > 1 {
                row.add(Quiet, format!(" {amount}"));
            }
            left = left.saturating_sub(width);
        }
    }
}

/// A line for each group, with why it can go or has to stay.
fn groups(page: &mut Page, groups: &[Group]) {
    let names = groups.iter().map(|group| group.name.width());
    let name = names.max().unwrap_or(0);
    let name = if page.pipe {
        name
    } else {
        name.min(page.width / 3)
    } + 2;
    let mut before = "";
    for group in groups {
        let tool = group.sort == Sort::Tools;
        let (ink, verdict) = standing(group.verdict, tool);
        let stays = group.standing().stays();
        let amount = match stays {
            true => bytes(group.bytes),
            false => back(group.frees, group.bytes),
        };
        let new = page.pipe || std::mem::replace(&mut before, verdict) != verdict;
        page.row()
            .cell(ink, if new { verdict } else { "" }, 13)
            .add(if stays { Quiet } else { Bold }, format!("{amount:>9}"))
            .add(Quiet, format!("{:>5}  ", group.count))
            .cell(Plain, &group.name, name)
            .prose(Quiet, &group.why);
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

fn period(start: u32) -> String {
    let ago = if start > crate::text::days_ago(1) {
        age(start).to_lowercase()
    } else {
        when(start)
    };
    match ago.strip_suffix(" ago") {
        Some(span) => format!("in the last {span}"),
        None if ago == "yesterday" => "since yesterday".into(),
        None => ago,
    }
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
            // Round boundaries, so tiny layers never borrow space from the next one.
            let cells = |n| (width as f64 * n as f64 / disk.capacity as f64).round() as usize;
            let filled = cells(used);
            let mut row = page.row();
            // Shared blocks can make files add up to more than the disk uses.
            let scale = used as f64 / answer.scan.bytes.max(used).max(1) as f64;
            let boundary = |n| cells((n as f64 * scale) as u64).min(filled);
            let mut counted = 0;
            for usage in &answer.kinds {
                let start = boundary(counted);
                counted += usage.bytes;
                let end = boundary(counted);
                row.add(Kind(usage.kind), "━".repeat(end - start));
            }
            row.add(Quiet, "━".repeat(filled - boundary(counted)))
                .add(Quiet, "─".repeat(width - filled));
        }
    }
    scope(page, &answer.scan);
    if let Some(since) = &answer.changes {
        page.title(&delta(since.by))
            .text(format!(" {}", period(since.since)))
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
    if !clean.groups.is_empty() {
        chances(page, clean);
    }
    if answer.trash.count > 0 {
        page.row()
            .cell(Bold, "In the Trash", 13)
            .text(format!("{:>9}  ", bytes(answer.trash.bytes)))
            .add(Accent, "strata empty")
            .add(Quiet, " or ")
            .add(Accent, "strata undo");
    }
    page.row();
    if clean.safe.count + clean.unknown.count + clean.check.count > 0 {
        page.row()
            .add(Accent, "strata clean")
            .text("   Choose what goes to the Trash");
    }
    page.row()
        .add(Accent, "strata browse")
        .text("  Explore folder by folder");
    if !answer.scan.skipped.is_empty() {
        page.note("", "To read more folders, give your terminal Full Disk Access in System Settings > Privacy & Security.", Caution);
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
    if !answer.items.is_empty() {
        let branch = answer
            .items
            .iter()
            .filter_map(|p| p.branch.as_deref())
            .map(unicode_width::UnicodeWidthStr::width)
            .max()
            .unwrap_or(0)
            .clamp(7, (page.width / 5).max(7));
        let mut header = page.row();
        header
            .add(Quiet, "     Size     Built  Changed    ")
            .cell(Quiet, "Branch", branch + 2)
            .add(Quiet, "Path");
        for project in &answer.items {
            let item = &project.item;
            let path = page.path(&item.path);
            let mut row = page.row();
            row.add(Bold, format!("{:>9}  ", bytes(item.bytes)))
                .text(format!("{:>8}  ", bytes(project.made_bytes)))
                .cell(Quiet, &age(item.changed), 11)
                .cell(
                    Accent,
                    project.branch.as_deref().unwrap_or("unknown"),
                    branch,
                )
                .text("  ");
            if project.worktree {
                row.add(Quiet, "worktree  ");
            }
            row.text(path);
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
    let count = |some: &Suggestions| some.items.len() + some.more.count;
    if answer.groups.is_empty() {
        page.row().text("Nothing to clean up.");
        return page.write(out);
    }
    page.title("Plan").text("   Nothing moved");
    if count(&answer.safe) == 0 {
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
    page.row();
    groups(&mut page, &answer.groups);
    for (verdict, group) in [
        (Verdict::Safe, &answer.safe),
        (Verdict::Unknown, &answer.unknown),
        (Verdict::Check, &answer.check),
        (Verdict::OnlyCopy, &answer.only_copy),
    ] {
        let n = count(group);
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
    let label = label(item.kind, item.what, item.folder, usize::MAX);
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
    if item.added != 0 {
        page.row()
            .add(Quiet, "  Added        ")
            .text(age(item.added));
    }
    if !answer.largest.is_empty() {
        page.row();
        items(&mut page, "Inside", &answer.largest, Some(&item.path));
    }
    if !answer.groups.is_empty() {
        page.row();
        page.title("What in it could go");
        groups(&mut page, &answer.groups);
        page.row()
            .add(Accent, format!("strata clean {path}"))
            .text("   Choose what goes to the Trash");
    }
    page.write(out)
}

pub fn changes(answer: &Changes, out: &mut dyn Write) -> io::Result<()> {
    let mut page = Page::stdout();
    let since = &answer.since;
    let label = if since.remembered { "" } else { " added" };
    page.title(&delta(since.by))
        .text(format!("{label} {}", period(since.since)));
    if !since.remembered {
        page.row()
            .add(Quiet, "No earlier scan. Only new files are counted.");
    }
    let kind = |item: &crate::report::Changed| {
        item.what
            .or_else(|| (item.kind != crate::kind::Kind::Other).then(|| item.kind.name()))
    };
    let width = answer
        .items
        .iter()
        .filter_map(kind)
        .map(UnicodeWidthStr::width)
        .max()
        .unwrap_or(0);
    let wide = width > 0 && (page.pipe || page.width >= 54 + width);
    if !answer.items.is_empty() {
        let mut row = page.row();
        row.add(Quiet, "    Change  ");
        if since.remembered {
            row.add(Quiet, "  Before       Now  ");
        }
        if wide {
            row.cell(Quiet, "Kind", width + 2);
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
            row.cell(Quiet, kind(found).unwrap_or(""), width).text("  ");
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

pub fn emptied(answer: &Acted, expected: u64, out: &mut dyn Write) -> io::Result<()> {
    let mut page = acted("Deleted for good", answer);
    if let Some(frees) = answer.frees
        && !answer.done.is_empty()
    {
        page.row().add(Good, format!("{} back", bytes(frees)));
        if expected.saturating_sub(frees) > (expected / 10).max(1_000_000) {
            page.note("", "Other files may share the rest, or macOS may keep it in a snapshot for up to a day.", Quiet);
        }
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
    let mut failures = std::collections::BTreeMap::new();
    for failed in &answer.failed {
        failures
            .entry(&failed.reason)
            .or_insert_with(Vec::new)
            .push(&failed.path);
    }
    for (reason, paths) in failures {
        page.note("Failed   ", reason, Danger);
        for path in paths {
            let path = page.path(path);
            page.row().text("  ").text(path);
        }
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
    use crate::{demo, index::Listing, report};
    use unicode_width::UnicodeWidthStr;

    let listing = Listing::new(demo::disk().0);
    let judged = demo::judged(&listing.index);
    let weights = judged.weights.as_ref().unwrap();
    let mut answer = report::overview(&listing, &judged.advice, weights, None, &[], 10);
    answer.largest[0].path = format!("/Users/sam/{}/out.zip", "日本語".repeat(100)).into();
    for width in [60, 64, 76, 80, 90, 100, 120, 200] {
        let mut page = Page::plain(width);
        overview_page(&mut page, &answer);
        assert!(page.lines.iter().all(|line| line.width() <= width));
        assert!(page.lines.iter().any(|line| line.ends_with("out.zip")));
        // Groups that don't fit are counted, not cut.
        let line = |verdict: &str| page.lines.iter().find(|line| line.starts_with(verdict));
        assert_eq!(line("Safe").unwrap().ends_with(" more"), width < 90);
        assert!(line("Up to you").unwrap().contains("Older builds/ember-*"));
    }
}

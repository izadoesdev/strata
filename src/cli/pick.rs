//! Keep the choice independent of the view. Filtering, opening a group and resizing never change
//! what goes.
use super::{
    print,
    terminal::{Ink, Ink::*, Page, cut, dumb, interact, navigate},
};
use crate::{
    advice::{Advice, Judge, Verdict, safe, up_to},
    index::Listing,
    report::{self, Group, Item, Sort},
    text::{bytes, count, place},
    weigh::Weights,
};
use crossterm::event::{Event, KeyCode::*, KeyEvent};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{TryRecvError, channel},
    },
    thread,
};
use unicode_width::UnicodeWidthStr;

/// A terminal this wide also has room for a reason next to each name.
const WIDE: usize = 100;
/// What the longest of those takes that are about a group.
const REASON: usize = 38;

#[derive(Default)]
pub(super) struct Choice {
    pub advice: Vec<Advice>,
    pub items: Vec<Item>,
    parent: Vec<Option<usize>>,
    locked: Vec<bool>,
    selected: Vec<bool>,
    groups: Vec<Group>,
    /// The groups that show what is in them.
    open: Vec<(Verdict, Sort)>,
    rows: Vec<Row>,
    cursor: usize,
    filter: String,
    typing: bool,
    pub review: bool,
    confirm: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Group(usize),
    Item(usize),
}

impl Choice {
    /// Browse has already removed enclosing selections and checked for tools.
    pub fn review(advice: Vec<Advice>, items: Vec<Item>) -> Self {
        let n = items.len();
        Self {
            advice,
            items,
            parent: vec![None; n],
            locked: vec![false; n],
            selected: vec![true; n],
            rows: (0..n).map(Row::Item).collect(),
            review: true,
            ..Self::default()
        }
    }

    fn new(advice: &[Advice], items: Vec<Item>, groups: Vec<Group>, chosen: &[usize]) -> Self {
        let paths: HashMap<_, _> = items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.path.as_path(), i))
            .collect();
        let parent: Vec<_> = items
            .iter()
            .map(|item| {
                item.path
                    .ancestors()
                    .skip(1)
                    .find_map(|path| paths.get(path).copied())
            })
            .collect();
        // A locked item must not go along with an enclosing folder, even through a filter.
        let mut locked = vec![false; items.len()];
        for (i, entry) in advice.iter().enumerate() {
            if entry.tool.is_some() || entry.verdict == Verdict::OnlyCopy {
                for index in std::iter::successors(Some(i), |&j| parent[j]) {
                    locked[index] = true;
                }
            }
        }
        let mut selected = vec![false; items.len()];
        for &i in chosen {
            selected[i] = !locked[i];
        }
        let mut choice = Self {
            advice: advice.to_vec(),
            items,
            parent,
            locked,
            selected,
            groups,
            ..Self::default()
        };
        choice.refresh();
        choice
    }

    fn inside(&self, i: usize) -> Option<usize> {
        std::iter::successors(self.parent[i], |&j| self.parent[j]).find(|&j| self.selected[j])
    }

    fn goes(&self, i: usize) -> bool {
        self.selected[i] || self.inside(i).is_some()
    }

    fn chosen(&self) -> Vec<usize> {
        (0..self.items.len())
            .filter(|&i| self.selected[i] && self.inside(i).is_none())
            .collect()
    }

    /// What fits the filter, which is everything without one.
    fn matching(&self) -> Vec<usize> {
        let filter = self.filter.to_lowercase();
        let matches = |&i: &usize| {
            let item = &self.items[i];
            let what = item.what.unwrap_or(item.kind.name());
            let verdict = self.advice[i].verdict.name();
            [&*place(&item.path), what, verdict]
                .iter()
                .any(|text| text.to_lowercase().contains(&filter))
        };
        (0..self.items.len()).filter(matches).collect()
    }

    /// The items that this row stands for.
    fn members(&self, row: Row) -> Vec<usize> {
        match row {
            Row::Item(i) => vec![i],
            Row::Group(group) => {
                let all = self.groups[group].members.iter().copied();
                all.filter(|&i| !self.review || self.selected[i] && self.inside(i).is_none())
                    .collect()
            }
        }
    }

    /// What this row is listed under: a verdict, or that it has a command of its own.
    fn section(&self, row: Row) -> (Verdict, bool) {
        let i = match row {
            Row::Item(i) => i,
            Row::Group(group) => self.groups[group].members[0],
        };
        (self.advice[i].verdict, self.advice[i].tool.is_some())
    }

    fn is_open(&self, group: &Group) -> bool {
        let same =
            |(verdict, sort): &(Verdict, Sort)| (verdict, sort) == (&group.verdict, &group.sort);
        self.open.iter().any(same)
    }

    fn refresh(&mut self) {
        self.cursor = 0;
        self.rows.clear();
        let grouped = !self.groups.is_empty() && (self.review || self.filter.is_empty());
        if !grouped {
            let items = if self.review {
                self.chosen()
            } else {
                self.matching()
            };
            let mut rows: Vec<_> = items.into_iter().map(Row::Item).collect();
            if !self.review {
                rows.sort_by_key(|&row| self.section(row));
            }
            self.rows = rows;
            return;
        }
        for group in 0..self.groups.len() {
            let members = self.members(Row::Group(group));
            // One thing says more about itself than a group of one.
            if members.len() > 1 {
                self.rows.push(Row::Group(group));
            }
            if members.len() == 1 || self.is_open(&self.groups[group]) {
                self.rows.extend(members.into_iter().map(Row::Item));
            }
        }
    }

    /// Takes the groups again, now that more is known about them.
    fn regroup(&mut self, groups: Vec<Group>) {
        let current = self.rows.get(self.cursor).copied();
        let before = std::mem::replace(&mut self.groups, groups);
        self.refresh();
        let now = |row: &Row| match (*row, current) {
            (Row::Group(now), Some(Row::Group(then))) => {
                let (now, then) = (&self.groups[now], &before[then]);
                (now.verdict, &now.sort) == (then.verdict, &then.sort)
            }
            (now, then) => Some(now) == then,
        };
        self.cursor = self.rows.iter().position(now).unwrap_or(0);
    }

    /// The open group that the item in this row belongs to.
    fn around(&self, at: usize) -> Option<usize> {
        let Row::Item(i) = *self.rows.get(at)? else {
            return None;
        };
        let above = self.rows[..at].iter().rev();
        let group = above.copied().find_map(|row| match row {
            Row::Group(group) => Some(group),
            Row::Item(_) => None,
        })?;
        self.groups[group].members.contains(&i).then_some(group)
    }

    /// Shows what is in a group, or closes the one that this row belongs to.
    fn unfold(&mut self, open: bool) {
        let group = match self.rows.get(self.cursor) {
            Some(&Row::Group(group)) => Some(group),
            Some(Row::Item(_)) if !open => self.around(self.cursor),
            _ => None,
        };
        let Some(group) = group else { return };
        let one = &self.groups[group];
        let one = (one.verdict, one.sort.clone());
        self.open.retain(|other| *other != one);
        if open {
            self.open.push(one);
        }
        self.refresh();
        let place = self.rows.iter().position(|&row| row == Row::Group(group));
        self.cursor = place.unwrap_or(0);
    }

    /// Takes all of these along, or none if they all go already.
    fn toggle(&mut self, mut items: Vec<usize>) {
        items.retain(|&i| !self.locked[i] && self.inside(i).is_none());
        let select = items.iter().any(|&i| !self.selected[i]);
        for i in items {
            self.selected[i] = select;
        }
    }

    fn toggle_safe(&mut self) {
        let mut items = self.matching();
        items.retain(|&i| self.advice[i].verdict == Verdict::Safe);
        self.toggle(items);
    }

    /// Whether it is known what comes back when the chosen ones go.
    fn ready(&self, weights: &Weights) -> bool {
        weights.together(self.chosen()).is_some()
    }

    pub fn cancel_confirmation(&mut self) {
        self.confirm = false;
    }

    fn warnings(&self, verdict: Verdict) -> usize {
        let chosen = self.chosen().into_iter();
        chosen
            .filter(|&i| self.advice[i].verdict == verdict)
            .count()
    }

    pub fn key(&mut self, key: KeyEvent, ready: bool, step: usize) -> Option<bool> {
        if navigate(
            key.code,
            &mut self.cursor,
            self.rows.len(),
            step,
            self.typing,
        ) {
            return None;
        }
        match key.code {
            Right => self.unfold(true),
            Left => self.unfold(false),
            Char('l') if !self.typing => self.unfold(true),
            Char('h') if !self.typing => self.unfold(false),
            Esc if self.review => {
                self.review = false;
                self.cancel_confirmation();
                self.refresh();
            }
            Esc if self.typing || !self.filter.is_empty() => {
                self.typing = false;
                self.filter.clear();
                self.refresh();
            }
            Esc => return Some(false),
            Enter if self.typing => self.typing = false,
            Enter if self.review && ready && self.warnings(Verdict::OnlyCopy) > 0 => {
                self.confirm = true;
            }
            Char('M') if self.review && self.confirm && ready => return Some(true),
            Enter if self.review => return ready.then_some(true),
            Enter if self.chosen().is_empty() => self.unfold(true),
            Enter => {
                self.review = true;
                self.refresh();
            }
            Char(' ') if !self.review => {
                if let Some(&row) = self.rows.get(self.cursor) {
                    self.toggle(self.members(row));
                }
            }
            Backspace if !self.review && self.filter.pop().is_some() => self.refresh(),
            Char(c) if self.typing => {
                self.filter.push(c);
                self.refresh();
            }
            Char('q') => return Some(false),
            Char('a') if !self.review => self.toggle_safe(),
            Char('/') if !self.review => self.typing = true,
            Char(c) if !self.review => {
                self.typing = true;
                self.filter.push(c);
                self.refresh();
            }
            _ => {}
        }
        None
    }

    /// What comes back when all of these go, or no more than that.
    fn back(&self, weights: &Weights, items: Vec<usize>) -> String {
        let size = items.iter().map(|&i| self.items[i].bytes).sum();
        print::back(weights.together(items), size)
    }

    pub fn draw(&self, page: &mut Page, height: usize, weights: &Weights, weighing: Option<u64>) {
        let width = page.width;
        let chosen = self.chosen();
        let title = if self.review { "Review" } else { "Clean" };
        page.title(title)
            .text(format!("   {} selected   ", count(chosen.len() as u64)))
            .add(Good, format!("{} back", self.back(weights, chosen)));
        let mut line = page.row();
        if self.review {
            line.add(Caution, "Move these to the Trash?");
            let mut warnings = [Verdict::OnlyCopy, Verdict::Check, Verdict::Unknown]
                .into_iter()
                .map(|v| (v, self.warnings(v)))
                .filter(|&(_, n)| n > 0)
                .peekable();
            if self.rows.len() > 1 && warnings.peek().is_some() {
                let mut row = page.row();
                for (v, n) in warnings {
                    row.add(v.into(), format!("{}  {n}   ", v.name()));
                }
            }
        } else if self.typing || !self.filter.is_empty() {
            line.add(Accent, "/ ")
                .text(&self.filter)
                .add(Accent, if self.typing { "▏" } else { "" })
                .add(Quiet, format!("   {} found", count(self.rows.len() as u64)));
        } else if let Some(n) = weighing {
            line.add(Quiet, format!("Weighing   {} files", count(n)));
        } else {
            line.add(Quiet, "Space comes back when the Trash is empty");
        }
        let mut footer = page.blank();
        footer.row().add(Quiet, "─".repeat(width));
        match self.rows.get(self.cursor) {
            Some(&Row::Item(i)) => self.detail(&mut footer, weights, i),
            Some(&row @ Row::Group(group)) => {
                self.summary(&mut footer, weights, &self.groups[group], self.members(row));
            }
            None => {}
        }
        let keys = if self.review && !self.ready(weights) {
            "Weighing…   Esc back"
        } else if self.confirm {
            "Only copy. Press Shift+M to move to Trash   Esc back"
        } else if self.review && self.warnings(Verdict::OnlyCopy) > 0 {
            "↑↓ inspect   Enter continue   Esc back"
        } else if self.review {
            "↑↓ inspect   Enter move to Trash   Esc back"
        } else if self.typing {
            "↑↓ move   Space toggle   Enter finish filter   Esc clear"
        } else if width >= 66 {
            "↑↓ move  → open  Space pick  a safe  / filter  Enter review  Esc"
        } else {
            "↑↓→ move  Space pick  a safe  / filter  Enter review  Esc"
        };
        // The list stays where it is when one row has more to say than another.
        let room = height.saturating_sub(6);
        let lines = footer.lines.len().max(5).min(room);
        footer.lines.resize(lines, String::new());
        let end = height.saturating_sub(footer.lines.len() + 1);
        if self.rows.is_empty() {
            page.title("No matches.").text("   Esc clears the filter.");
        } else {
            self.list(page, end, weights);
        }
        page.lines.resize(end, String::new());
        page.lines.extend(footer.lines);
        page.row()
            .add(if self.confirm { Danger } else { Accent }, keys);
    }

    /// What there is to say about all of a group.
    fn summary(&self, page: &mut Page, weights: &Weights, group: &Group, members: Vec<usize>) {
        let size: u64 = members.iter().map(|&i| self.items[i].bytes).sum();
        page.row()
            .add(group.verdict.into(), group.verdict.name())
            .text("   ")
            .add(Bold, &group.name)
            .add(
                Quiet,
                format!("   {}   {} on disk", members.len(), bytes(size)),
            );
        page.note("", &group.why, Plain);
        let paths = members.iter().map(|&i| self.items[i].path.as_path());
        if let Some(around) = paths.reduce(shared).filter(|path| path.parent().is_some()) {
            page.row().add(Quiet, "In  ").text(place(around));
        }
        let mut row = page.row();
        if group.verdict == Verdict::OnlyCopy {
            row.add(Caution, "Kept out of this cleanup.   ");
        } else if group.sort != Sort::Tools {
            row.add(Good, format!("{} back   ", self.back(weights, members)));
        }
        if !self.is_open(group) {
            row.add(Quiet, "→ shows each of them");
        }
    }

    fn detail(&self, page: &mut Page, weights: &Weights, i: usize) {
        let width = page.width;
        let advice = &self.advice[i];
        let item = &self.items[i];
        page.row()
            .add(advice.verdict.into(), advice.verdict.name())
            .text("   ")
            .add(
                Bold,
                print::label(item.kind, item.what, item.folder, usize::MAX),
            )
            .add(Quiet, format!("   {} on disk", bytes(item.bytes)));
        if self.name(self.cursor).width() > self.room(width) {
            page.note("", &place(&item.path), Quiet);
        }
        page.note("", &advice.why, Plain);
        if let Some(parent) = self.inside(i) {
            page.row()
                .add(Caution, "Goes with  ")
                .text(place(&self.items[parent].path));
        } else if let Some(tool) = advice.tool {
            page.row().text("Clean with  ").add(Accent, tool);
        } else if self.locked[i] {
            page.row().add(Caution, "Kept out of this cleanup.");
        } else {
            let mut row = page.row();
            row.add(Good, format!("{} back alone", self.back(weights, vec![i])));
            if let Some(back) = &advice.back {
                if back.width() + 38 > width {
                    page.note("Get it back  ", back, Accent);
                } else {
                    row.text("   Get it back  ").add(Accent, back);
                }
            }
        }
    }

    fn mark(&self, members: &[usize]) -> (&'static str, Ink) {
        let all = |of: &dyn Fn(usize) -> bool| members.iter().all(|&i| of(i));
        let any = |of: &dyn Fn(usize) -> bool| members.iter().any(|&i| of(i));
        if all(&|i| self.inside(i).is_some()) {
            ("[in]", Caution)
        } else if all(&|i| self.advice[i].tool.is_some()) {
            ("tool", Quiet)
        } else if all(&|i| self.locked[i]) {
            ("keep", Quiet)
        } else if all(&|i| self.goes(i)) {
            ("[x] ", Good)
        } else if any(&|i| self.goes(i)) {
            ("[-] ", Good)
        } else {
            ("[ ] ", Plain)
        }
    }

    /// Whether the list has groups, which also say how many are in them.
    fn grouped(&self) -> bool {
        self.rows.iter().any(|row| matches!(row, Row::Group(_)))
    }

    /// What a row is called. What is in an open group is a step further in.
    fn name(&self, at: usize) -> String {
        match self.rows[at] {
            Row::Group(group) => {
                let group = &self.groups[group];
                let arrow = if self.is_open(group) { '▾' } else { '▸' };
                format!("{arrow} {}", group.name)
            }
            Row::Item(i) => {
                let step = match self.around(at) {
                    Some(_) => "    ",
                    None if self.grouped() => "  ",
                    None => "",
                };
                format!("{step}{}", place(&self.items[i].path))
            }
        }
    }

    /// The most room that a name has in the list.
    fn room(&self, width: usize) -> usize {
        let left = width.saturating_sub(if self.grouped() { 24 } else { 18 });
        left.saturating_sub(if width < WIDE { 0 } else { REASON })
    }

    fn list(&self, page: &mut Page, end: usize, weights: &Weights) {
        // Every viewport begins with a verdict, even halfway through a group.
        let mut start = self.cursor;
        let mut room = end.saturating_sub(page.lines.len() + 2);
        let section = |pos: usize| self.section(self.rows[pos]);
        while start > 0 {
            let cost = 1 + usize::from(section(start) != section(start - 1));
            if cost > room {
                break;
            }
            room -= cost;
            start -= 1;
        }
        let names: Vec<_> = (0..self.rows.len()).map(|at| self.name(at)).collect();
        let widest = names.iter().map(|name| name.width()).max().unwrap_or(0);
        let column = widest.min(self.room(page.width));
        let (grouped, wide) = (self.grouped(), page.width >= WIDE);
        for pos in start..self.rows.len() {
            let row = self.rows[pos];
            let (verdict, tool) = section(pos);
            let stays = tool || verdict == Verdict::OnlyCopy;
            if pos == start || section(pos - 1) != (verdict, tool) {
                if page.lines.len() + 2 > end {
                    break;
                }
                let (ink, name) = print::standing(verdict, tool);
                page.row()
                    .cell(ink, name, 12)
                    .add(Quiet, if stays { "Size" } else { "Back" });
            }
            if page.lines.len() >= end {
                break;
            }
            let current = pos == self.cursor;
            let members = self.members(row);
            let (count, (mark, ink)) = (members.len(), self.mark(&members));
            let amount = if stays {
                bytes(members.iter().map(|&i| self.items[i].bytes).sum())
            } else {
                self.back(weights, members)
            };
            let mut line = page.row();
            line.add(Accent, if current { "› " } else { "  " })
                .add(ink, mark)
                .add(
                    if current { Bold } else { Plain },
                    format!("{amount:>10}  "),
                );
            let name = &names[pos];
            let (count, name, about) = match row {
                Row::Group(group) => {
                    let why = &*self.groups[group].why;
                    (count.to_string(), cut(name, column), why)
                }
                Row::Item(i) => {
                    let item = &self.items[i];
                    let what = print::label(item.kind, item.what, item.folder, usize::MAX);
                    let about = self.around(pos).map_or(what, |_| &self.advice[i].why);
                    (String::new(), name.into(), about)
                }
            };
            if grouped {
                line.add(Quiet, format!("{count:>4}  "));
            }
            line.cell(if current { Accent } else { Plain }, &name, column);
            if wide {
                line.text("  ").prose(Quiet, about);
            }
        }
    }
}

/// The folder around both of these.
fn shared<'a>(one: &'a Path, other: &'a Path) -> &'a Path {
    let mut around = one.ancestors();
    around
        .find(|folder| other.starts_with(folder))
        .unwrap_or(one)
}

pub fn choose(
    listing: &Listing,
    judge: &Judge,
    advice: &[Advice],
    mut weights: Weights,
    chosen: Vec<usize>,
) -> io::Result<Option<(Vec<usize>, Weights)>> {
    if advice.is_empty() || dumb() {
        let plan = report::clean(listing, advice, &weights, &chosen, None, advice.len());
        print::clean(&plan, &mut io::stdout().lock())?;
        return Ok(None);
    }
    let items = advice
        .iter()
        .map(|entry| Item::new(listing, entry.id))
        .collect();
    let groups = |weights: &Weights| report::groups(listing, advice, weights, |_| true);
    let mut choice = Choice::new(advice, items, groups(&weights), &chosen);
    // What is safe says the most, and nobody should choose an only copy from a list.
    let mut steps = vec![safe(advice), up_to(Verdict::Check, advice)];
    steps.dedup_by_key(|step| step.len());
    steps.retain(|step| !weights.fit(step.len()));
    let stop = AtomicBool::new(false);
    let seen = AtomicU64::default();
    let (tell, news) = channel();
    thread::scope(|scope| {
        let (stop, seen) = (&stop, &seen);
        scope.spawn(move || {
            for step in steps {
                let weights = judge.weigh(step, seen, &|| stop.load(Relaxed));
                let Some(Ok(())) = weights.map(|weights| tell.send(weights)) else {
                    break;
                };
            }
        });
        let mut weighing = true;
        let result = interact(|input, page, height| {
            let redraw = input.is_some() || weighing;
            match news.try_recv() {
                Ok(better) => {
                    weights = better;
                    choice.regroup(groups(&weights));
                }
                Err(TryRecvError::Disconnected) => weighing = false,
                Err(TryRecvError::Empty) => {}
            }
            match input {
                Some(Event::Key(key)) => {
                    let step = height.saturating_sub(9).max(1);
                    if let Some(accept) = choice.key(key, choice.ready(&weights), step) {
                        return Ok(Some(accept));
                    }
                }
                Some(Event::Paste(text)) if !choice.review => {
                    choice.typing = true;
                    choice.filter.push_str(text.trim());
                    choice.refresh();
                }
                _ => {}
            }
            if redraw {
                let weighing = weighing.then(|| seen.load(Relaxed));
                choice.draw(page, height, &weights, weighing);
            }
            Ok(None)
        });
        stop.store(true, Relaxed);
        result.map(|accept| accept.then(|| (choice.chosen(), weights)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo, kind::Kind, testing, weigh::weigh};
    use std::fs;

    #[test]
    fn only_copies_need_a_separate_confirmation() {
        let listing = Listing::new(crate::demo::disk().0);
        let id = listing.roots[0];
        let advice = Advice::new(id, Verdict::OnlyCopy, "Nothing else has it.");
        let mut review = Choice::review(vec![advice], vec![Item::new(&listing, id)]);
        for key in [Char('M'), Enter, Enter, Char('m')] {
            assert_eq!(review.key(key.into(), true, 5), None);
        }
        assert_eq!(review.key(Char('M').into(), true, 5), Some(true));
    }

    #[test]
    fn filters_keep_the_selection_and_nested_items_count_once() {
        let root = testing::folder("pick");
        let names = [
            "site/target",
            "other",
            "site",
            ".cache/uv",
            "work",
            "work/notes",
            "other2",
        ];
        let mut items = vec![];
        let mut advice = vec![];
        for (index, name) in names.iter().enumerate() {
            let path = root.join(name);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("large"), vec![1; 16384]).unwrap();
            let verdict = match index {
                0 | 1 => Verdict::Safe,
                5 => Verdict::OnlyCopy,
                _ => Verdict::Check,
            };
            let mut entry = Advice::new(index as u32, verdict, "An explanation.");
            if index == 3 {
                entry.tool = Some("uv cache clean");
            }
            advice.push(entry);
            items.push(Item {
                path,
                kind: Kind::Builds,
                folder: true,
                what: Some("Rust build output"),
                bytes: 16384,
                files: 1,
                changed: 0,
                added: 0,
                incomplete: false,
            });
        }
        let paths = items
            .iter()
            .map(|item| item.path.clone())
            .collect::<Vec<_>>();
        let weights = weigh(&paths, &AtomicU64::default(), &|| false).unwrap();
        let mut choice = Choice::new(&advice, items, vec![], &[0]);
        assert_eq!(choice.chosen(), [0]);
        choice.toggle_safe();
        assert_eq!(choice.chosen(), [0, 1]);
        choice.toggle_safe();
        assert!(choice.chosen().is_empty());
        for i in [3, 4, 5] {
            choice.toggle(vec![i]);
            assert!(choice.chosen().is_empty());
        }
        choice.filter = "SITE".into();
        choice.refresh();
        assert_eq!(choice.rows, [0, 2].map(Row::Item));
        choice.toggle_safe();
        assert_eq!(choice.chosen(), [0]);
        choice.cursor = 1;
        choice.key(Char(' ').into(), true, 8);
        assert_eq!(choice.inside(0), Some(2));
        assert_eq!(choice.chosen(), [2]);
        assert_eq!(
            weights.back(|i| choice.selected[i]),
            weights.alone(2).unwrap()
        );
        assert!(weights.alone(2) > weights.alone(0));
        choice.filter = "nothing".into();
        choice.refresh();
        assert!(choice.rows.is_empty());
        assert_eq!(choice.chosen(), [2]);
        let enter = KeyEvent::from(Enter);
        assert_eq!(choice.key(enter, true, 8), None);
        assert_eq!(choice.rows, [Row::Item(2)]);
        assert_eq!(choice.key(enter, false, 8), None);
        assert_eq!(choice.key(enter, true, 8), Some(true));
        choice.items[2].path = root.join("世界".repeat(120)).join("target");
        for (width, height) in [(60, 16), (80, 24), (100, 32), (200, 50)] {
            let mut page = Page::plain(width);
            choice.draw(&mut page, height, &weights, None);
            assert_eq!(page.lines.len(), height);
            assert!(page.lines.iter().all(|line| line.width() <= width));
            assert!(page.lines.iter().any(|line| line.contains("target")));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_group_goes_as_one_and_opens_to_leave_some_out() {
        let index = demo::disk().0;
        let judged = demo::judged(&index);
        let listing = Listing::new(index);
        let (advice, weights) = (&judged.advice, judged.weights.clone().unwrap());
        let items = advice.iter().map(|one| Item::new(&listing, one.id));
        let groups = report::groups(&listing, advice, &weights, |_| true);
        let mut choice = Choice::new(advice, items.collect(), groups, &[]);
        let name = |choice: &Choice| match choice.rows[choice.cursor] {
            Row::Group(group) => choice.groups[group].name.clone(),
            Row::Item(i) => place(&choice.items[i].path),
        };
        let press = |choice: &mut Choice, key| assert_eq!(choice.key(key, true, 8), None);
        let closed = choice.rows.len();
        let older = "Older builds/ember-*";
        while name(&choice) != older {
            press(&mut choice, Down.into());
        }
        press(&mut choice, Char(' ').into());
        assert_eq!(choice.chosen().len(), 5);
        press(&mut choice, Right.into());
        assert_eq!(choice.rows.len(), closed + 5);
        press(&mut choice, Down.into());
        press(&mut choice, Char(' ').into());
        press(&mut choice, Left.into());
        assert_eq!((choice.rows.len(), &*name(&choice)), (closed, older));
        let members = choice.members(choice.rows[choice.cursor]);
        assert_eq!((members.len(), choice.mark(&members).0), (5, "[-] "));
        let four = choice.chosen();
        assert_eq!(four.len(), 4);

        // Better numbers can put the groups in another order.
        let mut groups = choice.groups.clone();
        groups.sort_by_key(|group| (group.verdict, group.bytes));
        choice.regroup(groups);
        assert_eq!(
            (name(&choice), choice.chosen()),
            (older.into(), four.clone())
        );

        // The review only has what goes.
        press(&mut choice, Enter.into());
        let all: Vec<_> = choice.rows.iter().map(|&row| choice.members(row)).collect();
        assert_eq!(all, std::slice::from_ref(&four));
        press(&mut choice, Right.into());
        assert_eq!(choice.rows.len(), 5);
        press(&mut choice, Esc.into());

        // Neither only copies nor what has its own command goes along.
        for row in choice.rows.clone() {
            choice.toggle(choice.members(row));
        }
        let safe = |i: &usize| advice[*i].tool.is_none() && advice[*i].verdict != Verdict::OnlyCopy;
        assert!(choice.chosen().iter().all(safe) && choice.chosen().len() > 10);
        for (width, height) in [(60, 16), (80, 24), (100, 32), (200, 50)] {
            for cursor in 0..choice.rows.len() {
                choice.cursor = cursor;
                let mut page = Page::plain(width);
                choice.draw(&mut page, height, &Weights::default(), Some(1));
                assert_eq!(page.lines.len(), height);
                assert!(page.lines.iter().all(|line| line.width() <= width));
                assert!(page.lines.iter().any(|line| line.starts_with('›')));
            }
        }
    }
}

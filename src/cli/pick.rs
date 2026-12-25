//! Keep the choice independent of the view. Filtering and resizing never change what goes.
use super::{
    print,
    terminal::{Ink::*, Page, dumb, interact, navigate},
};
use crate::{
    advice::{Advice, Judge, Verdict, safe, up_to},
    index::Listing,
    report::{self, Item},
    text::{bytes, count, place},
    weigh::Weights,
};
use crossterm::event::{Event, KeyCode::*, KeyEvent};
use std::{
    collections::HashMap,
    io,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    thread,
};

#[derive(Default)]
pub(super) struct Choice {
    pub advice: Vec<Advice>,
    pub items: Vec<Item>,
    parent: Vec<Option<usize>>,
    locked: Vec<bool>,
    selected: Vec<bool>,
    visible: Vec<usize>,
    cursor: usize,
    filter: String,
    typing: bool,
    pub review: bool,
    confirm: bool,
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
            visible: (0..n).collect(),
            review: true,
            ..Self::default()
        }
    }

    fn new(advice: &[Advice], items: Vec<Item>, chosen: &[usize]) -> Self {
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
            if entry.tool.is_some() || !matches!(entry.verdict, Verdict::Safe | Verdict::Check) {
                for index in std::iter::successors(Some(i), |&j| parent[j]) {
                    locked[index] = true;
                }
            }
        }
        let mut selected = vec![false; items.len()];
        for &i in chosen {
            selected[i] = !locked[i];
        }
        Self {
            advice: advice.to_vec(),
            items,
            parent,
            locked,
            selected,
            visible: (0..advice.len()).collect(),
            ..Self::default()
        }
    }

    fn inside(&self, i: usize) -> Option<usize> {
        std::iter::successors(self.parent[i], |&j| self.parent[j]).find(|&j| self.selected[j])
    }

    fn chosen(&self) -> Vec<usize> {
        (0..self.items.len())
            .filter(|&i| self.selected[i] && self.inside(i).is_none())
            .collect()
    }

    fn toggle(&mut self) {
        if let Some(&i) = self.visible.get(self.cursor)
            && !self.locked[i]
            && self.inside(i).is_none()
        {
            self.selected[i] = !self.selected[i];
        }
    }

    fn toggle_safe(&mut self) {
        let safe = self
            .visible
            .iter()
            .copied()
            .filter(|&i| self.advice[i].verdict == Verdict::Safe && !self.locked[i]);
        let select = safe.clone().any(|i| !self.selected[i]);
        for i in safe {
            self.selected[i] = select;
        }
    }

    fn refresh(&mut self) {
        self.cursor = 0;
        if self.review {
            self.visible = self.chosen();
            return;
        }
        let filter = self.filter.to_lowercase();
        self.visible = (0..self.items.len())
            .filter(|&i| {
                let item = &self.items[i];
                filter.is_empty()
                    || place(&item.path).to_lowercase().contains(&filter)
                    || item
                        .what
                        .unwrap_or(item.kind.name())
                        .to_lowercase()
                        .contains(&filter)
                    || self.advice[i]
                        .verdict
                        .name()
                        .to_lowercase()
                        .contains(&filter)
            })
            .collect();
    }

    /// The initial weights already cover a review of only safe items.
    fn ready(&self, weighing: bool) -> bool {
        !weighing
            || self
                .visible
                .iter()
                .all(|&i| self.advice[i].verdict == Verdict::Safe)
    }

    pub fn cancel_confirmation(&mut self) {
        self.confirm = false;
    }

    fn warnings(&self, verdict: Verdict) -> usize {
        self.visible
            .iter()
            .filter(|&&i| self.advice[i].verdict == verdict)
            .count()
    }

    pub fn key(&mut self, key: KeyEvent, ready: bool, step: usize) -> Option<bool> {
        if navigate(
            key.code,
            &mut self.cursor,
            self.visible.len(),
            step,
            self.typing,
        ) {
            return None;
        }
        match key.code {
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
            Enter if !self.chosen().is_empty() => {
                self.review = true;
                self.refresh();
            }
            Char(' ') if !self.review => self.toggle(),
            Backspace if !self.review => {
                self.filter.pop();
                self.refresh();
            }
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

    pub fn draw(&self, page: &mut Page, height: usize, weights: &Weights, weighing: Option<u64>) {
        let width = page.width;
        let chosen = self.chosen();
        let total = weights.back(|i| self.selected[i] || self.inside(i).is_some());
        let pending = if weighing.is_some() { "at least " } else { "" };
        let title = if self.review { "Review" } else { "Clean" };
        page.title(title)
            .text(format!("   {} selected   ", chosen.len()))
            .add(Good, format!("{pending}{} back", bytes(total)));
        let position = if self.visible.is_empty() {
            0
        } else {
            self.cursor + 1
        };
        let mut line = page.row();
        line.add(Quiet, format!("{position} of {}   ", self.visible.len()));
        if self.review {
            line.add(Caution, "Move these to the Trash?");
            let mut warnings = [Verdict::OnlyCopy, Verdict::Check]
                .into_iter()
                .map(|v| (v, self.warnings(v)))
                .filter(|&(_, n)| n > 0)
                .peekable();
            if self.visible.len() > 1 && warnings.peek().is_some() {
                let mut row = page.row();
                for (v, n) in warnings {
                    row.add(v.into(), format!("{}  {n}   ", v.name()));
                }
            }
        } else if self.typing || !self.filter.is_empty() {
            line.add(Accent, "/ ")
                .text(&self.filter)
                .add(Accent, if self.typing { "▏" } else { "" });
        } else if let Some(n) = weighing {
            line.add(Quiet, format!("Weighing   {} files", count(n)));
        } else {
            line.add(Quiet, "Space comes back when the Trash is empty");
        }
        let details = self.visible.get(self.cursor).copied();
        let mut footer = page.blank();
        footer.row().add(Quiet, "─".repeat(width));
        if let Some(i) = details {
            self.detail(&mut footer, weights, i);
        }
        let keys = if self.review && !self.ready(weighing.is_some()) {
            "Weighing…   Esc back"
        } else if self.confirm {
            "Only copy. Press Shift+M to move to Trash   Esc back"
        } else if self.review && self.warnings(Verdict::OnlyCopy) > 0 {
            "↑↓ inspect   Enter continue   Esc back"
        } else if self.review {
            "↑↓ inspect   Enter move to Trash   Esc back"
        } else if self.typing {
            "↑↓ move   Space toggle   Enter finish filter   Esc clear"
        } else {
            "↑↓ move  Space pick  a safe  / filter  Enter review  Esc"
        };
        let room = height.saturating_sub(6);
        footer.lines.truncate(room);
        let end = height.saturating_sub(footer.lines.len() + 1);
        if self.visible.is_empty() {
            page.title("No matches.").text("   Esc clears the filter.");
        } else {
            self.list(page, end);
        }
        page.lines.resize(end, String::new());
        page.lines.extend(footer.lines);
        page.row()
            .add(if self.confirm { Danger } else { Accent }, keys);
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
            if let Some(n) = weights.alone(i) {
                row.add(Good, format!("{} back alone", bytes(n)));
            } else {
                row.add(Quiet, "Weighing…");
            }
            if let Some(back) = &advice.back {
                if unicode_width::UnicodeWidthStr::width(back.as_str()) + 38 > width {
                    page.note("Get it back  ", back, Accent);
                } else {
                    row.text("   Get it back  ").add(Accent, back);
                }
            }
        }
    }

    fn list(&self, page: &mut Page, end: usize) {
        // Every viewport begins with a verdict, even halfway through a group.
        let mut start = self.cursor;
        let mut room = end.saturating_sub(page.lines.len() + 2);
        let verdict = |pos: usize| self.advice[self.visible[pos]].verdict;
        while start > 0 {
            let cost = 1 + usize::from(verdict(start) != verdict(start - 1));
            if cost > room {
                break;
            }
            room -= cost;
            start -= 1;
        }
        let wide = page.width >= 88;
        let path_width = page.width.saturating_sub(44);
        for pos in start..self.visible.len() {
            let i = self.visible[pos];
            let group = verdict(pos);
            if pos == start || verdict(pos - 1) != group {
                if page.lines.len() + 2 > end {
                    break;
                }
                let mut header = page.row();
                header
                    .cell(group.into(), group.name(), 12)
                    .add(Quiet, "Size  ");
                if wide {
                    header.cell(Quiet, "Path", path_width).add(Quiet, "Kind");
                } else {
                    header.add(Quiet, "Path");
                }
            }
            if page.lines.len() >= end {
                break;
            }
            let current = pos == self.cursor;
            let (mark, ink) = if self.inside(i).is_some() {
                ("[in]", Caution)
            } else if self.advice[i].tool.is_some() {
                ("tool", Quiet)
            } else if self.locked[i] {
                ("keep", Quiet)
            } else if self.selected[i] {
                ("[x] ", Good)
            } else {
                ("[ ] ", Plain)
            };
            let item = &self.items[i];
            let mut row = page.row();
            row.add(Accent, if current { "› " } else { "  " })
                .add(ink, mark)
                .add(
                    if current { Bold } else { Plain },
                    format!("  {:>8}  ", bytes(item.bytes)),
                );
            let ink = if current { Accent } else { Plain };
            if wide {
                row.cell(ink, &place(&item.path), path_width - 2)
                    .text("  ")
                    .add(
                        Quiet,
                        print::label(item.kind, item.what, item.folder, usize::MAX),
                    );
            } else {
                row.add(ink, place(&item.path));
            }
        }
    }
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
    let mut choice = Choice::new(advice, items, &chosen);
    let stop = AtomicBool::new(false);
    let seen = AtomicU64::default();
    thread::scope(|scope| {
        // Nobody should choose an only copy from a list.
        let all = up_to(Verdict::Check, advice);
        let mut worker = (safe(advice).len() < all.len())
            .then(|| scope.spawn(|| judge.weigh(all, &seen, &|| stop.load(Relaxed))));
        let result = interact(|input, page, height| {
            let mut redraw = input.is_some() || worker.is_some();
            if worker.as_ref().is_some_and(|worker| worker.is_finished()) {
                weights = worker
                    .take()
                    .unwrap()
                    .join()
                    .unwrap()
                    .ok_or_else(|| io::Error::other("Weighing stopped"))?;
                redraw = true;
            }
            match input {
                Some(Event::Key(key)) => {
                    let step = height.saturating_sub(9).max(1);
                    if let Some(accept) = choice.key(key, choice.ready(worker.is_some()), step) {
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
                choice.draw(
                    page,
                    height,
                    &weights,
                    worker.as_ref().map(|_| seen.load(Relaxed)),
                );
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
    use crate::{kind::Kind, testing, weigh::weigh};
    use std::fs;
    use unicode_width::UnicodeWidthStr;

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
        let mut choice = Choice::new(&advice, items, &[0]);
        assert_eq!(choice.chosen(), [0]);
        choice.toggle_safe();
        assert_eq!(choice.chosen(), [0, 1]);
        choice.toggle_safe();
        assert!(choice.chosen().is_empty());
        for i in [3, 4, 5] {
            choice.cursor = i;
            choice.toggle();
            assert!(choice.chosen().is_empty());
        }
        choice.filter = "SITE".into();
        choice.refresh();
        assert_eq!(choice.visible, [0, 2]);
        choice.toggle_safe();
        assert_eq!(choice.chosen(), [0]);
        choice.cursor = 1;
        choice.toggle();
        assert_eq!(choice.inside(0), Some(2));
        assert_eq!(choice.chosen(), [2]);
        assert_eq!(
            weights.back(|i| choice.selected[i]),
            weights.alone(2).unwrap()
        );
        assert!(weights.alone(2) > weights.alone(0));
        choice.filter = "nothing".into();
        choice.refresh();
        assert!(choice.visible.is_empty());
        assert_eq!(choice.chosen(), [2]);
        let enter = KeyEvent::from(Enter);
        assert_eq!(choice.key(enter, true, 8), None);
        assert_eq!(choice.visible, [2]);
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
}

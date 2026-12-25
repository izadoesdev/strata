//! Keep the choice independent of the view. Filtering and resizing never change what goes.
use super::{
    print,
    report::{self, Item},
    terminal::{Ink::*, Page, dumb},
};
use crate::{
    advice::{Advice, Judge, Verdict, safe},
    index::Listing,
    text::{bytes, count, place},
    weigh::Weights,
};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode::*, KeyEvent,
        KeyEventKind, KeyModifiers,
    },
    execute, queue,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    collections::HashMap,
    io::{self, Write},
    panic,
    sync::{
        Once,
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

struct Choice<'a> {
    advice: &'a [Advice],
    items: Vec<Item>,
    parent: Vec<Option<usize>>,
    locked: Vec<bool>,
    selected: Vec<bool>,
    visible: Vec<usize>,
    cursor: usize,
    filter: String,
    typing: bool,
    review: bool,
}

impl<'a> Choice<'a> {
    fn new(advice: &'a [Advice], items: Vec<Item>, chosen: &[usize]) -> Self {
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
            advice,
            items,
            parent,
            locked,
            selected,
            visible: (0..advice.len()).collect(),
            cursor: 0,
            filter: String::new(),
            typing: false,
            review: false,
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

    fn key(&mut self, key: KeyEvent, ready: bool, step: usize) -> Option<bool> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return matches!(key.code, Char('c' | 'd')).then_some(false);
        }
        let last = self.visible.len().saturating_sub(1);
        match key.code {
            Esc if self.review => {
                self.review = false;
                self.refresh();
            }
            Esc if self.typing || !self.filter.is_empty() => {
                self.typing = false;
                self.filter.clear();
                self.refresh();
            }
            Esc => return Some(false),
            Up => self.cursor = self.cursor.saturating_sub(1),
            Down => self.cursor = (self.cursor + 1).min(last),
            PageUp => self.cursor = self.cursor.saturating_sub(step),
            PageDown => self.cursor = (self.cursor + step).min(last),
            Home => self.cursor = 0,
            End => self.cursor = last,
            Enter if self.typing => self.typing = false,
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
            Char('j') => self.cursor = (self.cursor + 1).min(last),
            Char('k') => self.cursor = self.cursor.saturating_sub(1),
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

    fn draw(&self, page: &mut Page, height: usize, weights: &Weights, weighing: Option<u64>) {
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
        page.row().add(Accent, keys);
    }

    fn detail(&self, page: &mut Page, weights: &Weights, i: usize) {
        let width = page.width;
        let advice = &self.advice[i];
        let item = &self.items[i];
        page.row()
            .add(advice.verdict.into(), advice.verdict.name())
            .text("   ")
            .add(Bold, item.what.unwrap_or(item.kind.name()))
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
                    .add(Quiet, item.what.unwrap_or(item.kind.name()));
            } else {
                row.add(ink, place(&item.path));
            }
        }
    }
}

/// Release builds abort on panic, so Drop alone cannot put the terminal back.
fn restore() {
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        Show,
        LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();
}

fn enter() -> io::Result<()> {
    terminal::enable_raw_mode()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        Hide,
        EnableBracketedPaste
    )
}

static SIGNAL: AtomicI32 = AtomicI32::new(0);
extern "C" fn signal(number: i32) {
    SIGNAL.store(number, Relaxed);
}

struct Screen {
    handlers: Vec<(i32, libc::sighandler_t)>,
}

impl Screen {
    fn open() -> io::Result<Self> {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let previous = panic::take_hook();
            panic::set_hook(Box::new(move |info| {
                if terminal::is_raw_mode_enabled().unwrap_or(false) {
                    restore();
                }
                previous(info);
            }));
        });
        let mut screen = Self { handlers: vec![] };
        for number in [libc::SIGTSTP, libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: the handler only stores an atomic flag. Cleanup runs on the UI thread.
            let old = unsafe { libc::signal(number, signal as *const () as libc::sighandler_t) };
            if old == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            screen.handlers.push((number, old));
        }
        enter()?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore();
        for &(number, old) in &self.handlers {
            // SAFETY: restore the handler returned for this signal by signal().
            unsafe {
                libc::signal(number, old);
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
    let _screen = Screen::open()?;
    let stop = AtomicBool::new(false);
    let seen = AtomicU64::default();
    thread::scope(|scope| {
        let mut worker = (safe(advice).len() < advice.len())
            .then(|| scope.spawn(|| judge.weigh(advice, &seen, &|| stop.load(Relaxed))));
        let mut redraw = true;
        let mut step = 1;
        let result = (|| loop {
            if worker.as_ref().is_some_and(|worker| worker.is_finished()) {
                weights = worker
                    .take()
                    .unwrap()
                    .join()
                    .unwrap()
                    .ok_or_else(|| io::Error::other("Weighing stopped"))?;
                redraw = true;
            }
            if redraw || worker.is_some() {
                let mut page = Page::new(true);
                let height = match terminal::size()?.1 {
                    0 => 24,
                    height => height as usize,
                };
                step = height.saturating_sub(9).max(1);
                choice.draw(
                    &mut page,
                    height,
                    &weights,
                    worker.as_ref().map(|_| seen.load(Relaxed)),
                );
                let mut frame = vec![];
                for (y, line) in page.lines.iter().take(height).enumerate() {
                    queue!(frame, MoveTo(0, y as u16), Clear(ClearType::CurrentLine))?;
                    frame.extend_from_slice(line.as_bytes());
                }
                let mut out = io::stdout().lock();
                out.write_all(&frame)?;
                out.flush()?;
                redraw = false;
            }
            let mut suspend = false;
            match SIGNAL.swap(0, Relaxed) {
                libc::SIGTSTP => suspend = true,
                0 => {}
                _ => return Ok(None),
            }
            if !suspend && event::poll(Duration::from_millis(100))? {
                redraw = true;
                match event::read()? {
                    Event::Key(key)
                        if key.code == Char('z')
                            && key.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        suspend = true
                    }
                    Event::Key(key) => {
                        if let Some(accept) = choice.key(key, choice.ready(worker.is_some()), step)
                        {
                            return Ok(accept.then(|| (choice.chosen(), weights)));
                        }
                    }
                    Event::Paste(text) if !choice.review => {
                        choice.typing = true;
                        choice.filter.push_str(text.trim());
                        choice.refresh();
                    }
                    _ => {}
                }
            }
            if suspend {
                restore();
                // SAFETY: SIGSTOP suspends this process until the shell resumes it.
                unsafe {
                    libc::raise(libc::SIGSTOP);
                }
                enter()?;
                redraw = true;
            }
        })();
        stop.store(true, Relaxed);
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{kind::Kind, testing, weigh::weigh};
    use std::fs;
    use unicode_width::UnicodeWidthStr;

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
                created: 0,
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

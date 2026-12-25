//! Explore the index while Strata checks what could go. Only the open folder
//! needs the names of small files. Its temporary ids never leave that view.
mod draw;
mod selection;

use super::{
    How, act, look,
    terminal::{dumb, interact, navigate},
};
use crate::{
    advice::{Judge, safe},
    busy::Busy,
    index::{Index, Listing, Type},
    journal::Outcome,
    report::{self, Why},
    scan,
    text::{bytes, place},
};
use crossterm::event::{Event, KeyCode::*, KeyEvent};
use selection::{Marks, Plan};
use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    sync::{Arc, atomic::AtomicU64},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) fn browse(paths: &[PathBuf], how: &How) -> io::Result<()> {
    if !act::someone(how) || dumb() {
        return Err(io::Error::other(
            "Browse needs a terminal. Use strata ls instead.",
        ));
    }
    let mut browser = Browser::new(look(paths, how, None)?);
    let result = interact(|event, page, height| {
        let redraw = event.is_some();
        match event {
            Some(Event::Key(key)) if browser.key(key, height.saturating_sub(10).max(1)) => {
                return Ok(Some(false));
            }
            Some(Event::Paste(text)) if !browser.review && browser.changing.is_none() => {
                browser.typing = true;
                browser.filter.push_str(text.trim());
                browser.filter();
            }
            _ => {}
        }
        if browser.tick()? || redraw {
            browser.draw(page, height);
        }
        Ok(None)
    });
    // A key can close the screen, but must not interrupt a move before it is journalled.
    if let Some(change) = browser.changing {
        change.join().unwrap()?;
    }
    result.map(|_| ())
}

fn finished<T>(job: &mut Option<JoinHandle<T>>) -> Option<T> {
    if job.as_ref()?.is_finished() {
        return Some(job.take().unwrap().join().unwrap());
    }
    None
}

/// Weigh the safe items together. Two folders may share files that only
/// come back when both go, so adding their individual totals would be wrong.
fn savings(listing: &Listing) -> HashMap<u32, u64> {
    let judge = Judge::new(listing, None);
    let all = judge.all();
    let safe = safe(&all);
    let weights = judge.weigh(safe, &AtomicU64::default(), &|| false).unwrap();
    let mut inside = HashMap::<u32, Vec<usize>>::new();
    for (i, item) in safe.iter().enumerate() {
        let mut id = item.id;
        loop {
            inside.entry(id).or_default().push(i);
            let parent = listing[id].parent;
            if parent == id {
                break;
            }
            id = parent;
        }
    }
    if listing.roots.len() > 1 {
        inside.insert(listing.roots[0], (0..safe.len()).collect());
    }
    inside
        .into_iter()
        .map(|(id, items)| (id, weights.back(|i| items.binary_search(&i).is_ok())))
        .collect()
}

#[derive(Clone, Copy, Default)]
enum Order {
    #[default]
    Size,
    Newest,
    Oldest,
    Name,
}

fn changed(listing: &Listing, id: u32) -> u32 {
    listing
        .projects
        .get(&id)
        .map_or(listing[id].changed, |p| p.changed)
}

#[derive(Default)]
struct Rows {
    listing: Arc<Listing>,
    ids: Vec<u32>,
    names: Vec<String>,
    largest: u64,
    kind_width: usize,
}

impl Rows {
    fn read(index: Arc<Index>, folder: u32, order: Order) -> io::Result<Self> {
        let mut listing = Listing::new(index);
        let mut ids = vec![];
        // macOS presents System and Data together under /.
        let roots = if listing.roots[0] == folder {
            &listing.roots[..]
        } else {
            std::slice::from_ref(&folder)
        };
        let mut small = crate::index::Small {
            folder,
            ..Default::default()
        };
        for &id in roots {
            if listing.outdated(id) {
                let extra = scan::small_files(&listing, id)?;
                let offset = small.names.len() as u32;
                small.names.extend(extra.names);
                small.nodes.extend(extra.nodes.into_iter().map(|mut file| {
                    file.name += offset;
                    file
                }));
            }
            if id != folder {
                ids.extend(
                    listing[id]
                        .children()
                        .filter(|&child| listing[child].ty != Type::Small),
                );
            }
        }
        let _ = listing.show(small);
        ids.extend(
            listing
                .contents(folder)
                .into_iter()
                .filter(|&child| listing[child].ty != Type::Small),
        );
        let largest = ids.iter().map(|&id| listing[id].bytes).max().unwrap_or(0);
        match order {
            Order::Size => ids.sort_unstable_by_key(|&id| listing[id].rank()),
            Order::Newest => ids.sort_by_cached_key(|&id| std::cmp::Reverse(changed(&listing, id))),
            Order::Oldest => ids.sort_by_cached_key(|&id| {
                let time = changed(&listing, id);
                (time == 0, time)
            }),
            Order::Name => {
                ids.sort_by_cached_key(|&id| listing.name(id).to_string_lossy().to_lowercase())
            }
        }
        let names = ids
            .iter()
            .map(|&id| listing.name(id).to_string_lossy().to_lowercase())
            .collect();
        let kind_width = ids
            .iter()
            .map(|&id| {
                let node = &listing[id];
                unicode_width::UnicodeWidthStr::width(super::print::label(
                    node.kind,
                    node.what.name(),
                    node.dir(),
                    usize::MAX,
                ))
            })
            .max()
            .unwrap_or(0);
        Ok(Self {
            listing: Arc::new(listing),
            ids,
            names,
            largest,
            kind_width,
        })
    }
}

struct Update {
    outcome: Outcome,
    back: Option<u64>,
    newer: Option<(Arc<Index>, Vec<u32>)>,
}

impl Update {
    fn new(index: &Index, mut outcome: Outcome, back: Option<u64>) -> io::Result<Self> {
        let changes = std::mem::take(&mut outcome.changes);
        let newer = scan::refresh(index, changes, &Arc::default())
            .map_err(io::Error::other)?
            .map(|new| {
                let moved = new.follow(index);
                (Arc::new(new), moved)
            });
        Ok(Self {
            outcome,
            back,
            newer,
        })
    }
}

struct Browser {
    index: Arc<Index>,
    folder: u32,
    trail: Vec<(u32, String)>,
    rows: Rows,
    reading: Option<JoinHandle<io::Result<Rows>>>,
    focus: Option<PathBuf>,
    visible: Vec<u32>,
    cursor: usize,
    order: Order,
    filter: String,
    typing: bool,
    judging: Option<JoinHandle<HashMap<u32, u64>>>,
    safe: HashMap<u32, u64>,
    rested: Instant,
    explaining: Option<JoinHandle<io::Result<Why>>>,
    detail: Option<io::Result<Why>>,
    marks: Marks,
    planning: Option<JoinHandle<io::Result<Plan>>>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    plan: Option<Plan>,
    review: bool,
    changing: Option<JoinHandle<io::Result<Update>>>,
    notice: Option<Result<String, String>>,
}

impl Browser {
    fn new(listing: Listing) -> Self {
        let mut browser = Self {
            folder: listing.roots[0],
            index: listing.index,
            trail: vec![],
            rows: Rows::default(),
            reading: None,
            focus: None,
            visible: vec![],
            cursor: 0,
            order: Order::Size,
            filter: String::new(),
            typing: false,
            judging: None,
            safe: HashMap::new(),
            rested: Instant::now(),
            explaining: None,
            detail: None,
            marks: Marks::default(),
            planning: None,
            cancel: Arc::default(),
            plan: None,
            review: false,
            changing: None,
            notice: None,
        };
        browser.judge();
        browser.open(None);
        browser
    }

    fn judge(&mut self) {
        self.safe.clear();
        let listing = Listing::new(self.index.clone());
        self.judging = Some(thread::spawn(move || savings(&listing)));
    }

    fn open(&mut self, focus: Option<PathBuf>) {
        self.reset_detail();
        self.focus = focus;
        self.rows = Rows::default();
        self.visible.clear();
        self.typing = false;
        let (index, folder, order) = (self.index.clone(), self.folder, self.order);
        self.reading = Some(thread::spawn(move || Rows::read(index, folder, order)));
    }

    fn loaded(&mut self, rows: Rows) {
        self.rows = rows;
        let cursor = self.cursor;
        self.filter();
        let listing = &self.rows.listing;
        let target = self.focus.take().and_then(|path| {
            let name = path.file_name()?;
            self.visible
                .iter()
                .position(|&id| listing.name(id) == name && listing.path(id) == path)
        });
        self.cursor = target
            .unwrap_or(cursor)
            .min(self.visible.len().saturating_sub(1));
    }

    fn current(&self) -> Option<u32> {
        self.visible.get(self.cursor).copied()
    }

    fn filter(&mut self) {
        self.reset_detail();
        self.cursor = 0;
        if self.reading.is_some() {
            return;
        }
        let pattern = self.filter.to_lowercase();
        self.visible.clear();
        if pattern.is_empty() {
            self.visible.extend_from_slice(&self.rows.ids);
        } else {
            let matching = self
                .rows
                .ids
                .iter()
                .zip(&self.rows.names)
                .filter(|(_, name)| name.contains(&pattern));
            self.visible.extend(matching.map(|(&id, _)| id));
        }
    }

    fn reset_detail(&mut self) {
        // Dropping the handle discards a late answer, even if the next
        // folder gives one of its small files the very same id.
        self.explaining = None;
        self.detail = None;
        self.rested = Instant::now();
    }

    fn selection_changed(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.plan = None;
        self.planning = None;
        if !self.marks.is_empty() {
            let marks = self.marks.clone();
            let index = self.index.clone();
            self.cancel = Arc::default();
            let cancel = self.cancel.clone();
            self.planning = Some(thread::spawn(move || Plan::new(&index, marks, &cancel)));
        }
    }

    fn tick(&mut self) -> io::Result<bool> {
        let mut redraw = false;
        if let Some(result) = finished(&mut self.changing) {
            self.apply(result?);
            redraw = true;
        }
        if let Some(result) = finished(&mut self.reading) {
            match result {
                Ok(rows) => self.loaded(rows),
                Err(error) => self.notice = Some(Err(error.to_string())),
            }
            redraw = true;
        }
        if let Some(safe) = finished(&mut self.judging) {
            self.safe = safe;
            redraw = true;
        }
        if let Some(result) = finished(&mut self.planning) {
            match result {
                Ok(plan) => self.plan = Some(plan),
                Err(error) => {
                    self.review = false;
                    self.notice = Some(Err(error.to_string()));
                }
            }
            redraw = true;
        }
        if let Some(detail) = finished(&mut self.explaining) {
            self.detail = Some(detail);
            redraw = true;
        }
        if self.detail.is_none()
            && self.explaining.is_none()
            && !self.review
            && self.rested.elapsed() >= Duration::from_millis(140)
            && let Some(id) = self.current()
        {
            let listing = self.rows.listing.clone();
            self.explaining = Some(thread::spawn(move || {
                if listing[id].dir() {
                    Ok(report::why(&Judge::new(&listing, None), id))
                } else {
                    let path = listing.path(id);
                    let info = path.symlink_metadata()?;
                    Ok(report::why_file(&path, &info, &Busy::now()))
                }
            }));
        }
        Ok(redraw)
    }

    fn apply(&mut self, update: Update) {
        let Update {
            outcome,
            back,
            newer,
        } = update;
        let undo = back.is_none();
        let mut focus = self.current().map(|id| self.rows.listing.path(id));
        for item in &outcome.done {
            if undo && item.from.parent() == Some(&self.index.path(self.folder)) {
                focus = Some(item.from.clone());
            } else if !undo {
                self.marks.remove(&item.from);
            }
        }
        let n = outcome.done.len();
        self.notice = Some(if let Some((path, reason)) = outcome.failed.first() {
            Err(format!("{n} moved. {}  {}", reason, place(path)))
        } else if n == 0 {
            Ok("Nothing to put back.".into())
        } else if undo {
            Ok(format!("Put back {n} from the Trash."))
        } else {
            Ok(format!(
                "Moved {n} to the Trash. {} back when empty.",
                bytes(back.unwrap_or_default())
            ))
        });
        if let Some((index, moved)) = newer {
            let mut listing = Listing::new(self.index.clone());
            let follow = listing.update(index.clone(), moved);
            while follow(self.folder).is_none() {
                self.folder = self.trail.pop().unwrap().0;
                self.filter.clear();
            }
            self.folder = follow(self.folder).unwrap();
            for (folder, _) in &mut self.trail {
                *folder = follow(*folder).unwrap();
            }
            self.marks.follow(&follow);
            self.index = index;
            self.judge();
            self.open(focus);
        }
        self.selection_changed();
    }

    fn key(&mut self, key: KeyEvent, step: usize) -> bool {
        if self.changing.is_some() {
            return false;
        }
        if self.review {
            if key.code == Char('q') {
                return true;
            }
            if key.code == Esc {
                self.review = false;
                if let Some(plan) = &mut self.plan {
                    plan.choice.cancel_confirmation();
                }
                return false;
            }
            if let Some(plan) = &mut self.plan {
                match plan.choice.key(key, true, step) {
                    Some(false) => return true,
                    Some(true) => {
                        self.review = false;
                        let index = self.index.clone();
                        let plan = self.plan.take().unwrap();
                        self.changing = Some(thread::spawn(move || {
                            let back = plan.back;
                            Update::new(&index, plan.send(&index), Some(back))
                        }));
                    }
                    None => {}
                }
            }
            return false;
        }
        self.notice = None;
        if navigate(
            key.code,
            &mut self.cursor,
            self.visible.len(),
            step,
            self.typing,
        ) {
            self.reset_detail();
            return false;
        }
        let current = self.current();
        match key.code {
            Esc if self.typing || !self.filter.is_empty() => {
                self.typing = false;
                self.filter.clear();
                self.filter();
            }
            Enter if self.typing => self.typing = false,
            Backspace if self.typing => {
                self.filter.pop();
                self.filter();
            }
            Char(c) if self.typing => {
                self.filter.push(c);
                self.filter();
            }
            Char('q') | Esc => return true,
            Char('/') => self.typing = true,
            Right | Char('l') | Enter => {
                if let Some(id) = current
                    && self.rows.listing[id].dir()
                {
                    self.trail
                        .push((self.folder, std::mem::take(&mut self.filter)));
                    self.folder = id;
                    self.cursor = 0;
                    self.open(None);
                }
            }
            Left | Char('h') | Backspace => {
                if let Some((folder, filter)) = self.trail.pop() {
                    let path = self.index.path(self.folder);
                    self.folder = folder;
                    self.filter = filter;
                    self.open(Some(path));
                }
            }
            Char('s') => {
                self.order = match self.order {
                    Order::Size => Order::Newest,
                    Order::Newest => Order::Oldest,
                    Order::Oldest => Order::Name,
                    Order::Name => Order::Size,
                };
                self.open(current.map(|id| self.rows.listing.path(id)));
            }
            Char(' ' | 'a') => {
                let listing = &self.rows.listing;
                if let Some(id) = current {
                    let ids = if key.code == Char('a') {
                        &self.visible[..]
                    } else {
                        std::slice::from_ref(&id)
                    };
                    if let Err(reason) = self.marks.toggle(listing, ids) {
                        self.notice = Some(Err(reason));
                    }
                    self.selection_changed();
                }
            }
            Char('r') if !self.marks.is_empty() => {
                if self.plan.is_none() && self.planning.is_none() {
                    self.selection_changed();
                }
                self.review = true;
            }
            Char('u') => {
                let index = self.index.clone();
                self.changing = Some(thread::spawn(move || {
                    let journal = act::journal()?;
                    Update::new(&index, journal.undo(journal.last()), None)
                }));
            }
            #[cfg(target_os = "macos")]
            Char('f') => {
                if let Some(id) = current {
                    let path = self.rows.listing.path(id);
                    thread::spawn(move || {
                        let _ = std::process::Command::new("/usr/bin/open")
                            .arg("-R")
                            .arg(path)
                            .output();
                    });
                }
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        advice::Verdict,
        cli::terminal::Page,
        journal::Trashed,
        scan::{Change, scan},
        testing,
    };
    use std::{fs, path::Path};
    use unicode_width::UnicodeWidthStr;

    fn listing(root: &Path, keep: u64) -> Listing {
        let index = scan(&[root.to_owned()], Some(keep), &Arc::default(), None).unwrap();
        Listing::new(Arc::new(index))
    }

    fn load(browser: &mut Browser) {
        let rows = browser.reading.take().unwrap().join().unwrap().unwrap();
        browser.loaded(rows);
    }

    fn fits(browser: &Browser) {
        for (width, height) in [(60, 16), (80, 24), (100, 32), (200, 60)] {
            let mut page = Page::plain(width);
            browser.draw(&mut page, height);
            assert_eq!(page.lines.len(), height);
            assert!(page.lines.iter().all(|line| line.width() <= width));
        }
    }

    #[test]
    fn small_files_keep_their_identity_across_folders_filters_moves_and_undo() {
        let root = testing::folder("browse");
        let name = format!("{}-notes.txt", "世界".repeat(30));
        let a = root.join("a").join(&name);
        let b = root.join("b").join(&name);
        for path in [&a, &b] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"hello").unwrap();
        }
        let mut browser = Browser::new(listing(&root, 1_000_000));
        browser.order = Order::Name;
        browser.open(None);
        load(&mut browser);
        browser.key(Right.into(), 5);
        load(&mut browser);
        fits(&browser);
        browser.key(Char(' ').into(), 5);
        browser.key(Left.into(), 5);
        load(&mut browser);
        assert_eq!(browser.rows.listing.name(browser.current().unwrap()), "a");
        browser.key(Down.into(), 5);
        browser.key(Right.into(), 5);
        load(&mut browser);
        browser.key(Char(' ').into(), 5);
        browser.filter = "NOTES".into();
        browser.filter();
        assert_eq!(browser.visible.len(), 1);
        browser.filter.push('x');
        browser.filter();
        assert!(browser.visible.is_empty());
        assert!(browser.marks.contains(&a) && browser.marks.contains(&b));
        browser.plan = Some(browser.planning.take().unwrap().join().unwrap().unwrap());
        browser.key(Char('r').into(), 5);
        fits(&browser);
        browser.key(Esc.into(), 5);
        browser.key(Esc.into(), 5);
        let item = Trashed {
            from: b.clone(),
            to: root.with_extension("away"),
            time: 1,
            inode: 0,
            frees: 0,
        };
        let outcome = || Outcome {
            changes: vec![Change {
                path: b.parent().unwrap().to_owned(),
                deep: false,
            }],
            done: vec![item.clone()],
            failed: vec![],
        };
        fs::rename(&b, &item.to).unwrap();
        browser.apply(Update::new(&browser.index, outcome(), Some(0)).unwrap());
        load(&mut browser);
        assert!(browser.current().is_none());
        assert!(browser.marks.contains(&a) && !browser.marks.contains(&b));
        fits(&browser);
        fs::rename(&item.to, &b).unwrap();
        browser.apply(Update::new(&browser.index, outcome(), None).unwrap());
        load(&mut browser);
        assert_eq!(browser.rows.listing.path(browser.current().unwrap()), b);
        assert_eq!(browser.marks.len(), 1);
        assert!(browser.marks.contains(&a));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_tool_cleans_its_own_folders() {
        let root = testing::folder("browse-tool");
        let cache = root.join(".cache/uv");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("test"), b"sample").unwrap();
        let listing = listing(&root, 0);
        let mut marks = Marks::default();
        for path in [cache.clone(), cache.join("test")] {
            let id = testing::find(&listing, &path);
            assert!(
                marks
                    .toggle(&listing, &[id])
                    .unwrap_err()
                    .contains("uv cache clean")
            );
            assert!(marks.is_empty());
        }
        // Someone can still decide about everything around them.
        marks
            .toggle(&listing, &[testing::find(&listing, &root.join(".cache"))])
            .unwrap();
        let plan = Plan::new(&listing.index, marks, &Default::default()).unwrap();
        assert_eq!(plan.choice.advice[0].verdict, Verdict::Check);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_files_only_count_when_every_name_goes() {
        let root = testing::folder("browse-shared");
        for project in ["one", "two"] {
            let dir = root.join(project);
            fs::create_dir_all(dir.join("target")).unwrap();
            fs::write(dir.join("Cargo.toml"), "package").unwrap();
            fs::write(dir.join("target/private"), vec![2; 1_100_000]).unwrap();
        }
        let shared = root.join("one/target/shared");
        fs::write(&shared, vec![1; 1_100_000]).unwrap();
        fs::hard_link(shared, root.join("two/target/shared")).unwrap();
        testing::rest(&root, 30);
        let listing = listing(&root, 0);
        let safe = savings(&listing);
        let [a, b] = ["one", "two"].map(|name| testing::find(&listing, &root.join(name)));
        assert!(safe[&listing.roots[0]] > safe[&a] + safe[&b]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn drawing_a_large_folder_only_visits_the_viewport_and_drops_late_details() {
        let root = testing::folder("browse-many");
        fs::write(root.join("file"), b"hello").unwrap();
        let mut index = (*listing(&root, 0).index).clone();
        for i in 1..100_000 {
            let mut file = index[1];
            file.name = index.names.len() as u32;
            file.inode += i;
            index.nodes.push(file);
            index.names.extend(format!("file-{i}").bytes());
        }
        index.nodes[0].children = (1, 100_001);
        let mut browser = Browser::new(Listing::new(Arc::new(index)));
        load(&mut browser);
        let old = root.join("file");
        let info = old.metadata().unwrap();
        browser.explaining = Some(thread::spawn(move || {
            Ok(report::why_file(&old, &info, &Busy::default()))
        }));
        browser.key(End.into(), 10);
        browser.tick().unwrap();
        assert!(browser.detail.is_none() && browser.explaining.is_none());
        assert_eq!(browser.cursor, 99_999);
        let start = Instant::now();
        fits(&browser);
        let draw = start.elapsed();
        let start = Instant::now();
        browser.filter = "FILE-99999".into();
        browser.filter();
        assert_eq!(browser.visible.len(), 1);
        eprintln!(
            "100,000 entries, four terminal sizes {draw:?}, filter {:?}",
            start.elapsed()
        );
        fs::remove_dir_all(root).unwrap();
    }
}

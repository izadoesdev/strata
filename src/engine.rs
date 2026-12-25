//! Keeps the results for a set of places up to date, so that nobody has to wait for a scan twice.
use crate::{
    advice::{Advice, Judge, Verdict, up_to},
    duplicates::Search,
    hashes::Hashes,
    history,
    index::{GONE, Index, Listing, Node},
    mac::{self, watch::Watcher},
    saved,
    scan::{self, Change, Progress},
    text::unix_now,
    weigh::Weights,
};
use std::{
    collections::HashMap,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

/// Duplicates this large are worth finding without being asked.
pub const AUTO_MIN: u64 = 10_000_000;
/// After a day, read everything again in case macOS left something out of its log.
const FRESH: u64 = 86_400;
/// The least time between updates while files keep changing.
const PAUSE: Duration = Duration::from_secs(5);

pub enum Order {
    /// Show these places instead.
    Open(Vec<PathBuf>),
    /// Read everything again.
    Rescan,
    /// End the scan. The first one leaves what it has read, any other what was there before.
    StopScan,
    /// Read these folders again now, because something was just moved out of or into them.
    Refresh(Vec<Change>),
    /// Look for files of at least this length with the same contents.
    Search(u64),
    StopSearch,
    /// Find out again what could go, and what every choice from that gives back.
    Judge,
    /// Whether to show changes as they happen. Turn it off while nobody is looking, and while
    /// someone is choosing files, so that nothing moves under the pointer.
    Live(bool),
}

pub enum Event {
    /// What follows is about these places. Nothing from before is any use.
    Opened(Vec<PathBuf>),
    /// Show this index from now on.
    Index {
        index: Arc<Index>,
        /// Where everything in the last index is now, by id, or `GONE`. Empty when ids stay the
        /// same.
        moved: Vec<u32>,
        matches: Arc<Matches>,
        judged: Arc<Judged>,
    },
    Matches(Arc<Matches>),
    Judged(Arc<Judged>),
    Status(Status),
    Failed(String),
}

/// What is going on.
#[derive(Clone, Default)]
pub struct Status {
    /// Reading everything, and since when.
    pub scan: Option<(Arc<Progress>, Instant)>,
    /// The index is still missing folders, because this is the first scan of these places.
    pub partial: bool,
    /// Asking macOS what changed since the results were saved.
    pub updating: bool,
    /// Comparing this many files.
    pub search: Option<(Arc<Search>, u64)>,
    /// Finding out what could go.
    pub judging: bool,
}

/// What could go, with what is safe first.
#[derive(Clone, Default)]
pub struct Judged {
    /// The id of something that is gone since is `GONE`.
    pub advice: Vec<Advice>,
    /// What comes back for any choice from the first ones of these. That takes longer to find out,
    /// so it begins with what is safe.
    pub weights: Option<Weights>,
}

impl Judged {
    /// The same for this index, and where everything is in it. That is empty when ids are the same.
    fn follow(&mut self, index: &Index, moved: &[u32]) {
        let known = self.advice.iter_mut().filter(|advice| advice.id != GONE);
        for advice in known.filter(|_| !moved.is_empty()) {
            advice.id = moved[advice.id as usize];
        }
        if let Some(weights) = &mut self.weights {
            let left = |id| if id == GONE { 0 } else { index[id].bytes };
            let sizes = self.advice.iter().map(|advice| left(advice.id));
            weights.follow(&sizes.collect::<Vec<_>>());
        }
    }
}

/// Groups of files with the same contents.
#[derive(Clone, Default)]
pub struct Matches {
    /// By the first file in each. All are at least two files.
    pub groups: HashMap<u32, Vec<u32>>,
    /// When the search began, since 1970.
    pub started: Duration,
    /// Space that every copy but one takes.
    pub extra: u64,
    /// Files shorter than this weren't compared. Zero before the first search.
    pub min: u64,
    /// Files that couldn't be read.
    pub failed: u64,
    /// The search ended before comparing every file.
    pub stopped: bool,
    pub elapsed: Duration,
}

impl Matches {
    fn add(&mut self, index: &Index, files: Vec<u32>) {
        if files.len() > 1 {
            self.extra += index.extra(&files);
            self.groups.insert(files[0], files);
        }
    }

    /// Whether a file still has the contents that were compared.
    fn holds(&self, old: &Node, new: &Index, id: u32) -> bool {
        let node = &new[id];
        // The index only has seconds.
        let untouched =
            node.changed == old.changed && u64::from(node.changed) < self.started.as_secs();
        let unchanged = || {
            let info = new.path(id).symlink_metadata();
            info.is_ok_and(|m| {
                Duration::new(m.ctime() as u64, m.ctime_nsec() as u32) < self.started
            })
        };
        node.length() == old.length() && (untouched || unchanged())
    }

    /// The same groups in a newer index, without files that are gone or have changed.
    fn follow(&self, old: &Index, new: &Index, moved: &[u32]) -> Self {
        let mut matches = Self {
            groups: HashMap::with_capacity(self.groups.len()),
            extra: 0,
            ..*self
        };
        for files in self.groups.values() {
            let files = files.iter().map(|&id| (id, moved[id as usize]));
            let files = files.filter(|&(id, now)| now != GONE && self.holds(&old[id], new, now));
            matches.add(new, files.map(|(_, now)| now).collect());
        }
        matches
    }
}

/// The last saved scan of these places, and what is needed to bring it up to date.
pub fn saved(paths: &[PathBuf]) -> Option<Index> {
    saved::load(&saved::folder()?, paths)
}

/// Saves a finished scan for next time. There is nothing to do about it when that fails.
pub fn save(paths: &[PathBuf], index: &Index) {
    if !index.stopped
        && let Some(folder) = saved::folder()
    {
        saved::save(&folder, paths, index).ok();
        history::remember(index);
    }
}

/// Results for these places as they are now, in the quickest way there is. `shortest` is for when
/// all files from that length have to be listed one by one.
pub fn look(
    paths: &[PathBuf],
    fresh: bool,
    shortest: Option<u64>,
    progress: &Arc<Progress>,
) -> Result<Index, String> {
    let fits = |index: &Index| shortest.is_none_or(|shortest| index.keep <= shortest);
    if !fresh && let Some(folder) = saved::folder() {
        let whole = saved::load(&folder, paths).filter(fits);
        if let Some(index) = whole.and_then(|index| catch_up(&index, vec![], progress)) {
            save(paths, &index);
            return Ok(index);
        }
        if let [path] = paths
            && let Some((index, again)) = saved::load_part(&folder, path)
            && fits(&index)
            && let Some(index) = catch_up(&index, again, progress)
        {
            return Ok(index);
        }
    }
    let index = scan::scan(paths, None, progress, None)?;
    if fits(&index) {
        save(paths, &index);
        return Ok(index);
    }
    scan::scan(paths, shortest, progress, None)
}

/// Brings results up to date with what macOS says changed since, and with `more` that did. `None`
/// when it can't tell, or when reading everything again is quicker.
pub fn catch_up(index: &Index, more: Vec<Change>, progress: &Arc<Progress>) -> Option<Index> {
    let behind = mac::watch::now().checked_sub(index.event)?;
    // macOS answers after about 150 ms, and gets through 250,000 changes a second.
    let answer = Duration::from_millis(150) + Duration::from_micros(behind.saturating_mul(4));
    let patience = index.elapsed.min(Duration::from_secs(5));
    if index.event == 0 || answer > patience || unix_now().saturating_sub(index.scanned) > FRESH {
        return None;
    }
    let (tell, news) = mpsc::channel();
    let _watcher = Watcher::start(&places(index), index.event, move |news| {
        tell.send(news).ok();
    })?;
    let start = Instant::now();
    let mut changes = HashMap::new();
    let mut event = index.event;
    loop {
        match news
            .recv_timeout(patience.checked_sub(start.elapsed())?)
            .ok()?
        {
            News::Changed(all, last) => {
                note(&mut changes, all);
                event = event.max(last);
            }
            News::CaughtUp => break,
            News::Lost => return None,
        }
    }
    // Someone may have let Strata read these since.
    note(&mut changes, more.into_iter().chain(index.unread()));
    let updated = scan::refresh(index, take(&mut changes), progress).ok()?;
    let mut index = updated.unwrap_or_else(|| index.clone());
    index.event = event;
    Some(index)
}

/// What macOS says about the folders it watches.
#[cfg_attr(not(target_os = "macos"), expect(dead_code))]
pub enum News {
    /// These folders changed, up to this point in its log.
    Changed(Vec<Change>, u64),
    /// Everything from before the watcher started has been reported.
    CaughtUp,
    /// Only a scan can tell what changed.
    Lost,
}

/// Follows ids through another index. No ids at first means that they were still the same.
fn further(ids: &mut Vec<u32>, moved: &[u32]) {
    if ids.is_empty() {
        ids.extend(moved);
        return;
    }
    for id in ids.iter_mut().filter(|id| **id != GONE) {
        *id = moved[*id as usize];
    }
}

type Changes = HashMap<PathBuf, bool>;

fn note(changes: &mut Changes, more: impl IntoIterator<Item = Change>) {
    for Change { path, deep } in more {
        *changes.entry(path).or_default() |= deep;
    }
}

fn take(changes: &mut Changes) -> Vec<Change> {
    let all = changes.drain();
    all.map(|(path, deep)| Change { path, deep }).collect()
}

fn places(index: &Index) -> Vec<PathBuf> {
    index.roots.iter().map(|&root| index.path(root)).collect()
}

/// The window's end of the engine.
pub struct Engine(Sender<Message>);

enum Message {
    Order(Order),
    News(News),
    Partial(Arc<Progress>, Index),
    Scanned(Arc<Progress>, Result<Index, String>),
    Found(Arc<Search>, Vec<u32>),
    Searched(Arc<Search>, u64),
    /// What could go so far, and whether that is all there is to find out.
    Judged(Arc<AtomicBool>, Judged, bool),
    Quit,
}

impl Engine {
    /// Opens these places, and tells the window about them from another thread.
    pub fn start(paths: Vec<PathBuf>, tell: impl Fn(Event) + Send + 'static) -> Self {
        let (sender, inbox) = mpsc::channel();
        let worker = Worker {
            tell: Box::new(tell),
            sender: sender.clone(),
            paths,
            index: Arc::default(),
            matches: Arc::default(),
            status: Status::default(),
            watcher: None,
            heard: HashMap::new(),
            ordered: HashMap::new(),
            event: 0,
            live: true,
            next: Instant::now(),
            unsaved: false,
            saved: Instant::now(),
            shortest: AUTO_MIN,
            search: None,
            untold: None,
            judged: Arc::default(),
            judging: None,
        };
        thread::spawn(move || worker.run(&inbox));
        Self(sender)
    }

    pub fn order(&self, order: Order) {
        self.0.send(Message::Order(order)).ok();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.0.send(Message::Quit).ok();
    }
}

struct Worker {
    tell: Box<dyn Fn(Event) + Send>,
    sender: Sender<Message>,
    paths: Vec<PathBuf>,
    index: Arc<Index>,
    matches: Arc<Matches>,
    status: Status,
    watcher: Option<Watcher>,
    /// Folders that changed since the index was last updated.
    heard: Changes,
    /// The ones the window asked for since the scan started.
    ordered: Changes,
    /// How far `heard` goes in macOS's log.
    event: u64,
    live: bool,
    /// When to show what changed next.
    next: Instant,
    unsaved: bool,
    saved: Instant,
    /// Files from this length are compared.
    shortest: u64,
    search: Option<Running>,
    /// When to show what the search has found since the last time.
    untold: Option<Instant>,
    judged: Arc<Judged>,
    /// How to stop finding out what could go, and where everything in the index that this is
    /// about is now. That is empty when ids are the same.
    judging: Option<(Arc<AtomicBool>, Vec<u32>)>,
}

/// A search in progress. It works on the index as it was, whatever happens in the meantime.
struct Running {
    search: Arc<Search>,
    index: Arc<Index>,
    /// Where everything in that index is now. Empty when ids are the same.
    moved: Vec<u32>,
    matches: Matches,
    start: Instant,
}

impl Worker {
    fn run(mut self, inbox: &Receiver<Message>) {
        self.open();
        loop {
            let due = [self.untold, self.stale().then_some(self.next)];
            let wait = due
                .into_iter()
                .flatten()
                .min()
                .map_or(Duration::from_secs(60), |time| {
                    time.saturating_duration_since(Instant::now())
                });
            match inbox.recv_timeout(wait) {
                Ok(Message::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(message) => self.hear(message),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if self.untold.is_some_and(|time| time <= now) {
                self.show_matches();
            }
            if self.stale() && self.next <= now {
                self.update();
            }
            // Long enough that saving never adds up to much.
            if self.unsaved && self.saved.elapsed() > Duration::from_secs(600) {
                self.save();
            }
        }
        self.stop();
    }

    /// Whether there are changes to show. The ids of a first scan have to stay the same.
    fn stale(&self) -> bool {
        self.live && !self.heard.is_empty() && !self.status.partial
    }

    fn hear(&mut self, message: Message) {
        match message {
            Message::Order(Order::Open(paths)) => {
                self.stop();
                self.paths = paths;
                self.open();
            }
            Message::Order(Order::Rescan) => self.scan(),
            Message::Order(Order::StopScan) => {
                if let Some((progress, _)) = &self.status.scan {
                    let stop = if self.status.partial {
                        &progress.finish
                    } else {
                        &progress.cancel
                    };
                    stop.store(true, Relaxed);
                }
            }
            Message::Order(Order::Refresh(changes)) => {
                if self.status.scan.is_some() {
                    note(&mut self.ordered, changes.clone());
                }
                note(&mut self.heard, changes);
                if !self.status.partial {
                    self.update();
                }
            }
            Message::Order(Order::Search(min)) => {
                self.shortest = min;
                self.search(false);
            }
            Message::Order(Order::StopSearch) => {
                self.end_search(true);
                self.tell_status();
            }
            Message::Order(Order::Judge) => {
                self.judge(Verdict::Check);
                self.tell_status();
            }
            Message::Order(Order::Live(live)) => {
                self.live = live;
                if live && self.watcher.is_none() && self.status.scan.is_none() {
                    self.watch();
                }
                if !live && self.unsaved && self.saved.elapsed() > Duration::from_secs(60) {
                    self.save();
                }
            }
            Message::News(News::Changed(changes, last)) => {
                note(&mut self.heard, changes);
                self.event = last;
            }
            Message::News(News::CaughtUp) => {}
            Message::News(News::Lost) => self.scan(),
            Message::Partial(scan, index) if self.is_scanning(&scan) => self.show(index, vec![]),
            Message::Scanned(scan, result) if self.is_scanning(&scan) => self.scanned(result),
            Message::Found(search, files) => self.found(&search, files),
            Message::Searched(search, failed) => {
                if let Some(running) = self.running(&search) {
                    running.matches.failed = failed;
                    self.end_search(false);
                    self.tell_status();
                }
            }
            Message::Judged(run, judged, done) => self.show_judged(&run, judged, done),
            _ => {}
        }
    }

    /// Whether this is the scan that is going on, and not one that was given up.
    fn is_scanning(&self, scan: &Arc<Progress>) -> bool {
        let current = self.status.scan.as_ref();
        current.is_some_and(|(current, _)| Arc::ptr_eq(current, scan))
    }

    fn running(&mut self, search: &Arc<Search>) -> Option<&mut Running> {
        let running = self.search.as_mut();
        running.filter(|running| Arc::ptr_eq(&running.search, search))
    }

    /// Reads folders that only answer after everything else, once they do.
    fn progress(&self, background: bool) -> Arc<Progress> {
        let late = self.sender.clone();
        Arc::new(Progress {
            background,
            late: Some(Box::new(move |path| {
                let change = Change { path, deep: true };
                late.send(Message::Order(Order::Refresh(vec![change]))).ok();
            })),
            ..Default::default()
        })
    }

    /// Shows what is known about these places, then finds out what changed.
    fn open(&mut self) {
        self.index = Arc::default();
        self.matches = Arc::default();
        self.judged = Arc::default();
        self.shortest = AUTO_MIN;
        (self.tell)(Event::Opened(self.paths.clone()));
        if let Some(index) = saved(&self.paths) {
            self.status.updating = true;
            self.show(index, vec![]);
            self.tell_status();
            let updated = catch_up(&self.index, vec![], &self.progress(false));
            self.status.updating = false;
            if let Some(index) = updated {
                self.replace(index);
                self.watch();
                self.judge(Verdict::Unknown);
                return self.search_unasked();
            }
        }
        self.scan();
    }

    /// Ends everything about these places.
    fn stop(&mut self) {
        if let Some((progress, _)) = self.status.scan.take() {
            progress.cancel.store(true, Relaxed);
        }
        self.end_search(true);
        self.stop_judging();
        if self.unsaved {
            self.save();
        }
        self.watcher = None;
        self.heard.clear();
        self.ordered.clear();
        self.status = Status::default();
    }

    fn save(&mut self) {
        save(&self.paths, &self.index);
        self.unsaved = false;
        self.saved = Instant::now();
    }

    /// Hears about every change since the index was made, and then as they happen.
    fn watch(&mut self) {
        let sender = self.sender.clone();
        self.event = self.index.event;
        self.watcher = None;
        if self.event != 0 {
            self.watcher = Watcher::start(&places(&self.index), self.event, move |news| {
                sender.send(Message::News(news)).ok();
            });
        }
    }

    fn tell_status(&self) {
        (self.tell)(Event::Status(self.status.clone()));
    }

    fn show(&mut self, index: Index, moved: Vec<u32>) {
        self.index = Arc::new(index);
        (self.tell)(Event::Index {
            index: self.index.clone(),
            moved,
            matches: self.matches.clone(),
            judged: self.judged.clone(),
        });
    }

    /// Shows an index with other ids, and follows everything that has one.
    fn replace(&mut self, index: Index) {
        let moved = index.follow(&self.index);
        self.matches = Arc::new(self.matches.follow(&self.index, &index, &moved));
        if let Some(search) = &mut self.search {
            search.matches = search.matches.follow(&self.index, &index, &moved);
            further(&mut search.moved, &moved);
        }
        Arc::make_mut(&mut self.judged).follow(&index, &moved);
        if let Some((_, before)) = &mut self.judging {
            further(before, &moved);
        }
        self.show(index, moved);
    }

    /// Reads the folders that changed.
    fn update(&mut self) {
        let start = Instant::now();
        let changes = take(&mut self.heard);
        match scan::refresh(&self.index, changes, &self.progress(false)) {
            Ok(Some(mut index)) => {
                index.event = self.event;
                self.replace(index);
                self.unsaved = true;
            }
            Ok(None) => {}
            // The changes are only known here, so this takes reading everything.
            Err(_) => self.scan(),
        }
        // A drive that never rests is read for a twentieth of the time at most.
        self.next = Instant::now() + PAUSE.max(start.elapsed() * 20);
    }

    fn scan(&mut self) {
        if self.status.scan.is_some() {
            return;
        }
        self.end_search(true);
        let partial = self.index.is_empty();
        let progress = self.progress(!partial);
        self.ordered.clear();
        self.status.partial = partial;
        self.status.scan = Some((progress.clone(), Instant::now()));
        self.tell_status();
        let (paths, sender) = (self.paths.clone(), self.sender.clone());
        thread::spawn(move || {
            let publish = |index| {
                sender.send(Message::Partial(progress.clone(), index)).ok();
            };
            let publish: Option<&dyn Fn(Index)> = if partial { Some(&publish) } else { None };
            let result = scan::scan(&paths, None, &progress, publish);
            sender.send(Message::Scanned(progress, result)).ok();
        });
    }

    fn scanned(&mut self, result: Result<Index, String>) {
        let partial = self.status.partial;
        self.status.scan = None;
        self.status.partial = false;
        match result {
            Ok(index) => {
                if partial {
                    self.show(index, vec![]);
                } else {
                    self.replace(index);
                }
                self.heard = std::mem::take(&mut self.ordered);
                self.next = Instant::now();
                self.watch();
                self.save();
                self.judge(Verdict::Unknown);
                self.search_unasked();
            }
            Err(reason) => {
                if partial {
                    self.show(Index::default(), vec![]);
                }
                self.tell_status();
                (self.tell)(Event::Failed(reason));
            }
        }
    }

    /// Finds out what could go, and then what that gives back, up to the `worst` of it. What
    /// something may still need has the most files, so that is for when someone looks at it.
    fn judge(&mut self, worst: Verdict) {
        self.stop_judging();
        if self.status.partial || self.index.is_empty() {
            return;
        }
        let run = Arc::<AtomicBool>::default();
        self.judging = Some((run.clone(), vec![]));
        self.status.judging = true;
        let (listing, sender) = (Listing::new(self.index.clone()), self.sender.clone());
        thread::spawn(move || {
            let judge = Judge::new(&listing, None);
            let mut judged = Judged {
                advice: judge.all(),
                weights: None,
            };
            let tell = |judged: &Judged, done| {
                let judged = Message::Judged(run.clone(), judged.clone(), done);
                sender.send(judged).ok();
            };
            tell(&judged, false);
            let weigh = |advice| judge.weigh(advice, &AtomicU64::default(), &|| run.load(Relaxed));
            let [safe, all] = [Verdict::Safe, worst].map(|worst| up_to(worst, &judged.advice));
            judged.weights = weigh(safe);
            if safe.len() < all.len() {
                tell(&judged, false);
                judged.weights = weigh(all);
            }
            tell(&judged, true);
        });
    }

    fn stop_judging(&mut self) {
        if let Some((run, _)) = self.judging.take() {
            run.store(true, Relaxed);
        }
        self.status.judging = false;
    }

    fn show_judged(&mut self, run: &Arc<AtomicBool>, mut judged: Judged, done: bool) {
        let current = self.judging.as_ref();
        let Some((_, moved)) = current.filter(|(current, _)| Arc::ptr_eq(current, run)) else {
            return;
        };
        judged.follow(&self.index, moved);
        // What was known before is better than less.
        if !done && self.judged.weights.is_some() {
            return;
        }
        self.judged = Arc::new(judged);
        (self.tell)(Event::Judged(self.judged.clone()));
        if done {
            self.stop_judging();
            self.tell_status();
        }
    }

    fn search_unasked(&mut self) {
        if mac::auto_check() && !self.index.stopped {
            self.search(true);
        } else {
            self.tell_status();
        }
    }

    fn search(&mut self, background: bool) {
        if self.status.partial || self.index.is_empty() {
            return self.tell_status();
        }
        self.end_search(true);
        // Shorter files aren't in the index one by one.
        let min = self.shortest.max(self.index.keep).max(1);
        let files = self.index.candidates(min..u64::MAX);
        let search = Arc::new(Search {
            hashes: Hashes::open(),
            background,
            ..Default::default()
        });
        self.search = Some(Running {
            search: search.clone(),
            index: self.index.clone(),
            moved: vec![],
            matches: Matches {
                min,
                started: UNIX_EPOCH.elapsed().unwrap_or_default(),
                ..Default::default()
            },
            start: Instant::now(),
        });
        self.status.search = Some((search.clone(), files.len() as u64));
        self.tell_status();
        let (index, sender) = (self.index.clone(), self.sender.clone());
        thread::spawn(move || {
            let found = |files| {
                sender.send(Message::Found(search.clone(), files)).ok();
            };
            let failed = search.run(files, |id| index.path(id), found);
            sender.send(Message::Searched(search, failed)).ok();
        });
    }

    fn found(&mut self, search: &Arc<Search>, files: Vec<u32>) {
        let index = self.index.clone();
        let Some(running) = self.running(search) else {
            return;
        };
        let now = |id: u32| {
            let now = running.moved.get(id as usize).map_or(id, |&now| now);
            let holds = || running.matches.holds(&running.index[id], &index, now);
            (now != GONE && holds()).then_some(now)
        };
        let files = files.into_iter().filter_map(now).collect();
        running.matches.add(&index, files);
        let soon = Instant::now() + Duration::from_millis(150);
        self.untold.get_or_insert(soon);
    }

    /// Shows what a search has found once that is as much as before, so nothing disappears only
    /// to come back.
    fn show_matches(&mut self) {
        self.untold = None;
        if let Some(search) = &self.search
            && search.matches.groups.len() >= self.matches.groups.len()
        {
            self.matches = Arc::new(search.matches.clone());
            (self.tell)(Event::Matches(self.matches.clone()));
        }
    }

    fn end_search(&mut self, stopped: bool) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        self.untold = None;
        if let Some((running, _)) = self.status.search.take() {
            running.cancel.store(true, Relaxed);
        }
        search.matches.stopped = stopped;
        search.matches.elapsed = search.start.elapsed();
        if !stopped || search.matches.groups.len() >= self.matches.groups.len() {
            self.matches = Arc::new(search.matches);
            (self.tell)(Event::Matches(self.matches.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use std::{fs, path::Path};

    /// What a window would show, kept up to date the way it does.
    struct Screen {
        engine: Engine,
        events: Receiver<Event>,
        index: Arc<Index>,
        matches: Arc<Matches>,
        judged: Arc<Judged>,
        status: Status,
        /// Something the user is looking at.
        open: Option<u32>,
        failed: Option<String>,
    }

    impl Screen {
        fn new(path: &Path) -> Self {
            let (tell, events) = mpsc::channel();
            let engine = Engine::start(vec![path.to_owned()], move |event| {
                tell.send(event).ok();
            });
            Self {
                engine,
                events,
                index: Arc::default(),
                matches: Arc::default(),
                judged: Arc::default(),
                status: Status::default(),
                open: None,
                failed: None,
            }
        }

        fn until(&mut self, done: impl Fn(&Self) -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !done(self) {
                let left = end.saturating_duration_since(Instant::now());
                match self
                    .events
                    .recv_timeout(left)
                    .expect("nothing more happened")
                {
                    Event::Opened(_) => {
                        self.index = Arc::default();
                        self.matches = Arc::default();
                        self.open = None;
                    }
                    Event::Index {
                        index,
                        moved,
                        matches,
                        judged,
                    } => {
                        let now = |id: u32| match moved.get(id as usize) {
                            Some(&id) => Some(id).filter(|&id| id != GONE),
                            None => Some(id),
                        };
                        self.open = self.open.and_then(now);
                        (self.index, self.matches) = (index, matches);
                        self.judged = judged;
                    }
                    Event::Matches(matches) => self.matches = matches,
                    Event::Judged(judged) => self.judged = judged,
                    Event::Status(status) => self.status = status,
                    Event::Failed(reason) => self.failed = Some(reason),
                }
                for files in self.matches.groups.values() {
                    let length = self.index[files[0]].length();
                    assert!(files.iter().all(|&id| self.index[id].length() == length));
                }
            }
        }

        fn rest(&mut self) {
            let idle = |s: &Self| s.status.scan.is_none() && s.status.search.is_none();
            self.until(|s| idle(s) && s.matches.min != 0);
        }

        fn has(&self, path: &Path) -> bool {
            (0..self.index.nodes.len() as u32).any(|id| self.index.path(id) == path)
        }

        fn copies(&self) -> Vec<Vec<PathBuf>> {
            let groups = self.matches.groups.values();
            let mut groups: Vec<Vec<_>> = groups
                .map(|files| files.iter().map(|&id| self.index.path(id)).collect())
                .collect();
            groups.iter_mut().for_each(|files| files.sort_unstable());
            groups.sort_unstable();
            groups
        }
    }

    #[test]
    fn follows_the_disk_and_keeps_its_place() {
        let root = testing::folder("engine");
        let (keep, gone) = (root.join("keep"), root.join("gone"));
        fs::create_dir(&keep).unwrap();
        fs::create_dir(&gone).unwrap();
        for path in [keep.join("a"), keep.join("b"), gone.join("c")] {
            fs::write(path, vec![7; AUTO_MIN as usize]).unwrap();
        }
        for path in [keep.join("d"), gone.join("e")] {
            fs::write(path, vec![8; 2_000_000]).unwrap();
        }
        let mut screen = Screen::new(&root);
        screen.rest();
        assert_eq!(
            screen.copies(),
            [[gone.join("c"), keep.join("a"), keep.join("b")]]
        );
        assert_eq!(screen.matches.extra, 2 * AUTO_MIN);

        // Searching further down keeps what was found.
        screen.engine.order(Order::Search(1_000_000));
        screen.until(|s| s.matches.min == 1_000_000 && s.status.search.is_none());
        assert_eq!(screen.copies().len(), 2);

        // Something moved out of a folder that is open.
        screen.open = Some(testing::find(&screen.index, &keep));
        fs::remove_dir_all(&gone).unwrap();
        fs::create_dir(root.join("before")).unwrap();
        let change = Change {
            path: root.clone(),
            deep: false,
        };
        screen.engine.order(Order::Refresh(vec![change]));
        screen.until(|s| !s.has(&gone));
        assert_eq!(screen.index.path(screen.open.unwrap()), keep);
        assert_eq!(screen.copies(), [[keep.join("a"), keep.join("b")]]);
        assert_eq!(screen.matches.extra, AUTO_MIN);

        // One of them changes, but not its length.
        fs::write(keep.join("b"), vec![9; AUTO_MIN as usize]).unwrap();
        let change = Change {
            path: keep.clone(),
            deep: false,
        };
        screen.engine.order(Order::Refresh(vec![change]));
        screen.until(|s| s.matches.groups.is_empty());
        fs::write(keep.join("b"), vec![7; AUTO_MIN as usize]).unwrap();

        // Asking for a search doesn't keep a scan from finishing.
        screen.engine.order(Order::Rescan);
        screen.engine.order(Order::Search(1_000_000));
        screen.until(|s| s.status.scan.is_some());
        screen.rest();
        assert_eq!(screen.copies(), [[keep.join("a"), keep.join("b")]]);

        // A full scan finds what nobody mentioned, and compares again from the same length.
        fs::write(keep.join("f"), vec![8; 2_000_000]).unwrap();
        screen.engine.order(Order::Rescan);
        screen.until(|s| s.status.scan.is_some());
        screen.until(|s| s.has(&keep.join("f")));
        assert_eq!(screen.index.path(screen.open.unwrap()), keep);
        screen.rest();
        assert_eq!(screen.copies().len(), 2);

        // Other places start from nothing.
        screen.engine.order(Order::Open(vec![root.join("before")]));
        screen.until(|s| s.index.is_empty());
        screen.rest();
        assert!(screen.open.is_none() && screen.copies().is_empty());
        assert_eq!(screen.index.files, 0);
        assert!(screen.failed.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn says_what_could_go_while_things_move() {
        let root = testing::folder("engine-judged");
        let caches = root.join("Library/Caches");
        let [one, two] = ["one", "two"].map(|name| caches.join(name));
        let shared = root.join(".cache/uv");
        for (cache, size) in [(&one, 2_000_000), (&two, 3_000_000), (&shared, 4_000_000)] {
            fs::create_dir_all(cache).unwrap();
            fs::write(cache.join("data"), vec![1; size]).unwrap();
        }
        let mut screen = Screen::new(&root);
        screen.until(|s| s.judged.weights.is_some() && !s.status.judging);
        let paths = |screen: &Screen| {
            let left = screen.judged.advice.iter().filter(|a| a.id != GONE);
            left.map(|advice| screen.index.path(advice.id))
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(&screen), [&two, &one, &shared].map(Clone::clone));
        // Nobody has asked about what something may still need.
        let known = |screen: &Screen, item| screen.judged.weights.as_ref()?.alone(item);
        assert!(known(&screen, 1).is_some() && known(&screen, 2).is_none());

        fs::remove_dir_all(&two).unwrap();
        fs::write(caches.join("a file that comes first"), "").unwrap();
        let change = |path: &PathBuf| Change {
            path: path.clone(),
            deep: false,
        };
        screen
            .engine
            .order(Order::Refresh(vec![change(&caches), change(&two)]));
        screen.until(|s| !s.has(&two));
        assert_eq!(paths(&screen), [&one, &shared].map(Clone::clone));
        let left = |screen: &Screen, size: u64| {
            let (advice, weights) = (&screen.judged.advice, screen.judged.weights.as_ref());
            let left = weights.unwrap().back(|i| advice[i].id != GONE);
            assert!((size..size + 10_000).contains(&left), "{left} of {size}");
        };
        left(&screen, 2_000_000);

        // Something else empties it, and fills it again.
        let write = |screen: &Screen, size: u64| {
            fs::write(one.join("data"), vec![1; size as usize]).unwrap();
            screen.engine.order(Order::Refresh(vec![change(&one)]));
        };
        let holds = |s: &Screen, size| {
            let bytes = s.index[testing::find(&s.index, &one)].bytes;
            (size..size + 10_000).contains(&bytes)
        };
        for size in [500_000, 2_000_000] {
            write(&screen, size);
            screen.until(|s| holds(s, size));
            left(&screen, size);
        }

        // It changes again while Strata looks at it.
        screen.engine.order(Order::Judge);
        write(&screen, 1_000_000);
        screen.until(|s| s.status.judging);
        screen.until(|s| !s.status.judging);
        assert_eq!(screen.judged.advice.len(), 2);
        assert!(holds(&screen, 1_000_000));
        assert!(known(&screen, 1).is_some_and(|back| back >= 4_000_000));
        left(&screen, 5_000_000);
        fs::remove_dir_all(root).unwrap();
    }

    /// The log is only there on a Mac.
    #[test]
    #[cfg(target_os = "macos")]
    fn catches_up_with_what_changed_while_closed() {
        let root = testing::folder("closed");
        let folder = root.join("a/b");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("old"), vec![1; 5000]).unwrap();
        let mut screen = Screen::new(&root);
        screen.rest();
        assert!(screen.has(&folder.join("old")));
        drop(screen);

        let paths = [root.clone()];
        let mut before = saved(&paths).unwrap();
        // As if there was too much to read everything again.
        before.elapsed = Duration::from_secs(3);
        fs::write(folder.join("new"), vec![1; 9000]).unwrap();
        fs::remove_file(folder.join("old")).unwrap();
        // macOS writes changes down after a moment.
        thread::sleep(Duration::from_secs(2));
        let now = catch_up(&before, vec![], &Arc::default()).unwrap();
        let fresh = scan::scan(&paths, None, &Arc::default(), None).unwrap();
        assert_eq!((now.files, now.total()), (fresh.files, fresh.total()));
        assert!(now.event > before.event);

        // The window shows changes by itself, unless it was told to wait. Other programs make
        // them here, because macOS leaves out what this one does.
        let live = folder.join("live");
        let run = |program: &str| {
            let status = std::process::Command::new(program).arg(&live).status();
            assert!(status.unwrap().success());
        };
        let mut screen = Screen::new(&root);
        screen.rest();
        assert!(screen.has(&folder.join("new")));
        run("/usr/bin/touch");
        screen.until(|s| s.has(&live));
        screen.engine.order(Order::Live(false));
        run("/bin/rm");
        thread::sleep(PAUSE + Duration::from_secs(2));
        assert!(screen.events.try_recv().is_err());
        screen.engine.order(Order::Live(true));
        screen.until(|s| !s.has(&live));
        fs::remove_dir_all(root).unwrap();
    }
}

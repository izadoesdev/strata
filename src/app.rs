//! Window state. Only the visible rows are drawn. A pending query leaves the old rows usable.
mod cleanup;
mod review;
use crate::{
    advice::{Advice, Verdict},
    commands::*,
    engine::{Engine, Event, Judged, Matches, Order, Status},
    field::TextField,
    history::{self, Difference},
    index::{GONE, Listing, Type},
    journal::{Outcome, Trashed},
    kind::Kind,
    mac,
    report::{self, Why},
    scan,
    text::{days_ago, place},
};
use gpui::{prelude::*, *};
pub use review::{Plan, PlanRow, Receipt};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Overview,
    Browse,
    Folder(u32),
    Category(Kind),
    Large,
    Repos,
    Worktrees,
    Cleanup,
    Changes,
    Generated,
    Duplicates,
    Group(u32),
    Skipped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Size,
    Name,
    Last,
}

#[derive(Clone, Default)]
pub struct Query {
    pub page: Page,
    pub text: String,
    pub min: u64,
    pub days: u32,
    pub period: u32,
    pub sort: Sort,
    pub reverse: bool,
    pub projects: Arc<Vec<u32>>,
    pub expanded: Vec<(Verdict, report::Sort)>,
}

impl Page {
    pub fn mapped(self) -> bool {
        matches!(self, Self::Overview | Self::Browse | Self::Folder(_))
    }

    fn folder(self, disk: &Listing) -> Option<u32> {
        match self {
            Self::Browse => disk
                .roots
                .first()
                .copied()
                .filter(|&id| disk.volumes(id).len() > 1),
            Self::Folder(id) => Some(id),
            _ => None,
        }
    }
}

impl Query {
    pub fn filtered(&self) -> bool {
        !self.text.is_empty() || self.min != 0 || self.days != 0
    }

    fn follow(
        &mut self,
        before: &crate::index::Index,
        old: &Matches,
        new: &Matches,
        now: &impl Fn(u32) -> Option<u32>,
    ) {
        use Page::*;
        match self.page {
            Folder(mut id) => loop {
                if let Some(found) = now(id) {
                    self.page = Folder(found);
                    break;
                }
                if before[id].parent == id {
                    self.page = Browse;
                    break;
                }
                id = before[id].parent;
            },
            Group(id) => {
                let files = &old.groups[&id];
                let mut surviving = files.iter().copied().filter_map(now);
                let first = surviving.next();
                self.page = first
                    .and_then(|file| {
                        if new.groups.contains_key(&file) {
                            Some(file)
                        } else {
                            new.groups
                                .iter()
                                .find(|(_, g)| g.contains(&file))
                                .map(|(&id, _)| id)
                                .or_else(|| surviving.find(|id| new.groups.contains_key(id)))
                        }
                    })
                    .map_or(Duplicates, Group);
            }
            Generated => Arc::make_mut(&mut self.projects).retain_mut(|id| remap(id, now)),
            _ => {}
        }
    }

    fn rows(&self, disk: &Listing, copies: &Matches, judged: &Judged) -> Vec<u32> {
        use Page::*;
        let mut ids = match self.page {
            Overview => disk.highlights.clone(),
            Large => disk.large.clone(),
            Category(k) => disk.by_kind[k as usize].clone(),
            Browse | Folder(_) => self.page.folder(disk).map_or_else(
                || disk.roots.clone(),
                |id| {
                    disk.contents(id)
                        .into_iter()
                        .filter(|&i| disk[i].ty != Type::Small)
                        .collect()
                },
            ),
            Cleanup => judged
                .advice
                .iter()
                .map(|a| a.id)
                .filter(|&id| id != GONE)
                .collect(),
            Changes => unreachable!("Changes include paths that no longer have an id"),
            Generated => {
                let mut ids: Vec<_> = self
                    .projects
                    .iter()
                    .filter_map(|p| disk.projects.get(p))
                    .flat_map(|p| p.generated.iter().copied())
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                ids
            }
            Worktrees | Repos => disk
                .projects
                .iter()
                .filter(|(_, p)| p.worktree == (self.page == Worktrees))
                .map(|(&id, _)| id)
                .collect(),
            Duplicates => {
                let groups = copies.groups.iter();
                let groups = groups.filter(|(_, files)| disk.extra(files) > 0);
                groups.map(|(&id, _)| id).collect()
            }
            Group(id) => copies.groups.get(&id).cloned().unwrap_or_default(),
            Skipped => (0..disk.errors.len() as u32).collect(),
        };
        let query = self.text.to_lowercase();
        if self.page == Skipped {
            let path = |i: u32| &disk.errors[i as usize].0;
            if !query.is_empty() {
                ids.retain(|&i| place(path(i)).to_lowercase().contains(&query));
            }
            ids.sort_unstable_by(|&i, &j| path(i).cmp(path(j)));
        } else {
            let size = |id| {
                if self.page == Duplicates {
                    disk.extra(&copies.groups[&id])
                } else {
                    disk[id].bytes
                }
            };
            let cutoff = (self.days > 0).then(|| days_ago(self.days));
            if self.filtered() {
                let hit = |&i: &u32| place(&disk.path(i)).to_lowercase().contains(&query);
                ids.retain(|&id| {
                    size(id) >= self.min
                        && disk[id].idle_since(cutoff)
                        && (query.is_empty()
                            || if self.page == Duplicates {
                                copies.groups[&id].iter().any(hit)
                            } else {
                                hit(&id)
                            })
                });
            }
            match self.sort {
                Sort::Size if matches!(self.page, Overview | Large | Category(_) | Cleanup) => {}
                Sort::Size => ids.sort_unstable_by_key(|&i| (Reverse(size(i)), disk[i].inode)),
                Sort::Last => ids.sort_unstable_by_key(|&i| (disk[i].changed, disk[i].inode)),
                Sort::Name => {
                    ids.sort_unstable_by(|&a, &b| disk.name(a).cmp(disk.name(b)).then(a.cmp(&b)))
                }
            }
        }
        if self.reverse {
            ids.reverse();
        }
        ids
    }
}

/// The row of each change. Small files don't have one, so theirs is the folder around them.
fn changed(disk: &Listing, changes: &[Difference]) -> Vec<u32> {
    let row = |change: &Difference| match change.id {
        Some(id) if disk[id].ty == Type::Small => disk[id].parent,
        Some(id) => id,
        None => GONE,
    };
    changes.iter().map(row).collect()
}

pub(crate) fn remap(id: &mut u32, now: &impl Fn(u32) -> Option<u32>) -> bool {
    if let Some(next) = now(*id) {
        *id = next;
        true
    } else {
        false
    }
}

#[derive(Default)]
pub struct Selection {
    pub ids: HashSet<u32>,
    /// How many go, without those that are inside another one, and what all of them take.
    pub count: usize,
    pub bytes: u64,
    pub back: Option<u64>,
    pub projects: usize,
    pub cursor: Option<usize>,
    anchor: Option<usize>,
}

impl Selection {
    fn set(&mut self, id: u32, yes: bool) {
        if yes {
            self.ids.insert(id);
        } else {
            self.ids.remove(&id);
        }
    }
}

/// What a line of a page is about, to find it again once the page has changed.
#[derive(PartialEq)]
enum Line {
    Id(u32),
    Path(PathBuf),
    Group(Verdict, report::Sort),
}

pub enum Panel {
    Menu(Vec<Cmd>, Point<Pixels>),
    Palette,
    Usage,
    Planning,
    Details(Box<Why>),
    Looking(PathBuf),
    Confirm(Box<Plan>),
    Empty(Vec<Trashed>),
    Moving(&'static str),
    Error(String),
    Failed(Outcome),
}

#[derive(Clone)]
pub struct Scroll {
    pub uniform: UniformListScrollHandle,
    pub list: ListState,
}
impl Default for Scroll {
    fn default() -> Self {
        Self {
            uniform: Default::default(),
            list: ListState::new(0, ListAlignment::Top, px(0.)),
        }
    }
}

#[derive(Default)]
pub struct Strata {
    engine: Option<Engine>,
    pub paths: Vec<PathBuf>,
    pub disk: Arc<Listing>,
    pub copies: Arc<Matches>,
    pub judged: Arc<Judged>,
    pub status: Status,
    live: bool,
    pub auto: bool,
    pub waiting: bool,
    pub failure: Option<String>,
    pub query: Query,
    pub history: Vec<(Query, Scroll)>,
    pub rows: Arc<Vec<u32>>,
    pub scroll: Scroll,
    pub cleanup: cleanup::Cleanup,
    pub map: crate::views::Map,
    pub kinds: Arc<std::sync::OnceLock<Vec<Kind>>>,
    pub recent: Vec<Difference>,
    pub since: Option<u32>,
    recent_task: Option<Task<()>>,
    pub review_safe: bool,
    pub show_group: Option<(Verdict, report::Sort)>,
    pub picked: Selection,
    pub panel: Option<Panel>,
    pub menu_index: usize,
    pub menu_scroll: UniformListScrollHandle,
    pub focus: Option<FocusHandle>,
    pub editing: bool,
    pub field: TextField,
    pub search: TextField,
    pub work: Option<Task<()>>,
    /// Someone already looked for rows, so none of them means that there is nothing.
    pub known: bool,
    pub operation: Option<Task<()>>,
    pub threshold: u64,
    pub review: Option<u64>,
    pub could: u64,
    by_id: HashMap<u32, usize>,
    manual: HashSet<u32>,
    judged_at: Option<Instant>,
    judge_when_ready: bool,
    pub changes: Vec<Difference>,
    pub compared: Option<u32>,
    pub receipt: Option<Receipt>,
    pub detail_scroll: ScrollHandle,
    pub sum: u64,
    pub newest: Option<u32>,
}

impl Strata {
    pub fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let view = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            view.upgrade()
                .is_none_or(|s| !matches!(s.read(cx).panel, Some(Panel::Moving(_))))
        });
        cx.observe_window_activation(w, |s, w, _| s.sync_live(w))
            .detach();
        Self {
            focus: Some(focus),
            auto: mac::auto_check(),
            live: true,
            ..Default::default()
        }
    }

    pub fn start(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let (tx, rx) = smol::channel::unbounded();
        self.waiting = true;
        self.paths = paths.clone();
        self.engine = Some(Engine::start(paths, move |event| {
            tx.try_send(event).ok();
        }));
        cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                if this
                    .update(cx, |s, cx| {
                        s.events(
                            std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok())),
                            cx,
                        )
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn order(&self, order: Order) {
        if let Some(engine) = &self.engine {
            engine.order(order)
        }
    }

    pub fn sync_live(&mut self, w: &Window) {
        let live = w.is_window_active() && self.picked.ids.is_empty() && self.panel.is_none();
        if live != self.live {
            self.live = live;
            self.order(Order::Live(live));
        }
    }

    pub fn events(&mut self, events: impl IntoIterator<Item = Event>, cx: &mut Context<Self>) {
        let mut rebuild = false;
        for event in events {
            match event {
                Event::Opened(paths) => {
                    self.paths = paths;
                    self.disk = Arc::new(Listing::new(Arc::default()));
                    self.copies = Arc::default();
                    self.judged = Arc::default();
                    self.status = Default::default();
                    self.failure = None;
                    self.threshold = 0;
                    self.review = None;
                    self.could = 0;
                    self.judged_at = None;
                    self.judge_when_ready = false;
                    self.recent.clear();
                    self.recent_task = None;
                    self.since = None;
                    self.by_id.clear();
                    self.manual.clear();
                    self.panel = None;
                    self.operation = None;
                    self.history.clear();
                    self.reset(Query::default(), Default::default());
                    self.waiting = true;
                    cx.spawn(async |this, cx| {
                        smol::Timer::after(Duration::from_millis(180)).await;
                        this.update(cx, |s, cx| {
                            s.waiting = false;
                            cx.notify()
                        })
                        .ok();
                    })
                    .detach();
                }
                Event::Index {
                    index,
                    moved,
                    matches,
                    judged,
                } => {
                    self.stay(|s| {
                        let before = s.disk.index.clone();
                        let empty = index.is_empty();
                        let map = Arc::make_mut(&mut s.disk).update(index, moved);
                        let now = move |id| if empty { None } else { map(id) };
                        s.follow(&before, matches, true, &now);
                        s.set_judged(judged);
                        now
                    });
                    self.kinds = Default::default();
                    self.recent_task = None;
                    self.failure = None;
                    rebuild = true;
                }
                Event::Matches(matches) => {
                    self.stay(|s| {
                        let before = s.disk.index.clone();
                        s.follow(&before, matches, false, &Some);
                        Some
                    });
                    rebuild |= matches!(self.query.page, Page::Group(_) | Page::Duplicates);
                }
                Event::Judged(judged) => {
                    self.judged_at = Some(Instant::now());
                    // A late result must never turn a safe selection into a risky one.
                    let changed = judged.advice.iter().any(|a| {
                        self.picked.ids.contains(&a.id)
                            && self
                                .advice(a.id)
                                .is_none_or(|old| old.verdict != a.verdict || old.tool != a.tool)
                    });
                    self.stay(|s| {
                        if changed {
                            s.picked = Default::default();
                            s.cancel_plan();
                        }
                        s.set_judged(judged);
                        Some
                    });
                    rebuild |= self.query.page == Page::Cleanup || self.query.page.mapped();
                }
                Event::Status(status) => {
                    if status.scan.is_some() {
                        self.failure = None;
                    }
                    if status.search.is_none() {
                        self.threshold = self.copies.min;
                    }
                    let started = (status.scan.is_some() || status.search.is_some())
                        && self.status.scan.is_none()
                        && self.status.search.is_none();
                    let finished = self.status.partial && !status.partial;
                    self.status = status;
                    if finished {
                        self.recent_changes(cx);
                    }
                    if self.judge_when_ready && !self.status.judging && !self.status.partial {
                        self.check_age(self.query.page);
                    }
                    if started {
                        cx.spawn(async |this, cx| {
                            loop {
                                smol::Timer::after(Duration::from_millis(350)).await;
                                if !this
                                    .update(cx, |s, cx| {
                                        cx.notify();
                                        s.status.scan.is_some() || s.status.search.is_some()
                                    })
                                    .unwrap_or(false)
                                {
                                    break;
                                }
                            }
                        })
                        .detach();
                    }
                }
                Event::Failed(error) => {
                    self.failure = Some(error);
                }
            }
        }
        if rebuild {
            self.rebuild(cx);
        }
        cx.notify();
    }

    fn cancel_plan(&mut self) {
        if matches!(self.panel, Some(Panel::Planning | Panel::Confirm(..))) {
            self.operation = None;
            self.panel = Some(Panel::Error(
                "The results changed. Review your selection and try again.".into(),
            ));
        }
    }

    /// What this line of the page is about.
    fn line(&self, i: usize) -> Option<Line> {
        let row = self.rows.get(i).copied();
        Some(match self.query.page {
            Page::Cleanup => {
                let line = self.cleanup.visible.get(i)?;
                let group = &self.cleanup.groups[line.group];
                let header = || Line::Group(group.verdict, group.sort.clone());
                line.id.map_or_else(header, Line::Id)
            }
            Page::Changes => Line::Path(self.changes.get(i)?.path.clone()),
            Page::Skipped => Line::Path(self.disk.errors[row? as usize].0.clone()),
            _ => Line::Id(row?),
        })
    }

    /// Changes the page without losing the line that someone is at. `change` returns where an id
    /// from before is now.
    fn stay<F: Fn(u32) -> Option<u32>>(&mut self, change: impl FnOnce(&mut Self) -> F) {
        let before = [self.picked.cursor, self.picked.anchor].map(|i| self.line(i?));
        let now = change(self);
        let [cursor, anchor] = before.map(|line| {
            let line = match line? {
                Line::Id(id) => Line::Id(now(id)?),
                line => line,
            };
            (0..self.item_count()).find(|&i| self.line(i).as_ref() == Some(&line))
        });
        self.picked.cursor = cursor;
        self.picked.anchor = anchor;
    }

    /// Keeps what is on the page until there is something newer. That takes a while, and nothing
    /// may blink in the meantime.
    fn follow(
        &mut self,
        before: &crate::index::Index,
        matches: Arc<Matches>,
        files_changed: bool,
        now: &impl Fn(u32) -> Option<u32>,
    ) {
        use Page::*;
        self.cancel_plan();
        let prior = self.query.page;
        for q in std::iter::once(&mut self.query).chain(self.history.iter_mut().map(|(q, _)| q)) {
            q.follow(before, &self.copies, &matches, now);
        }
        if !files_changed && !matches!(prior, Duplicates | Group(_)) {
            self.copies = matches;
            return;
        }
        let left = match prior {
            Folder(id) => now(id).is_none(),
            Group(_) => self.query.page == Duplicates,
            _ => false,
        };
        self.newest = self.newest.and_then(now);
        self.map.follow(now);
        match prior {
            // What was open is gone, so this is another page.
            _ if left => self.reset(self.query.clone(), Default::default()),
            Changes => {
                for change in &mut self.changes {
                    change.id = change.id.and_then(now);
                }
                self.rows = Arc::new(changed(&self.disk, &self.changes));
            }
            Skipped => {
                self.rows = Arc::new(self.query.rows(&self.disk, &matches, &self.judged));
            }
            _ => {
                let copied = |id: &u32| prior != Duplicates || matches.groups.contains_key(id);
                Arc::make_mut(&mut self.rows).retain_mut(|id| remap(id, now) && copied(id));
                let chosen = std::mem::take(&mut self.picked.ids).into_iter();
                self.picked.ids = chosen.filter_map(now).collect();
                self.update_total();
            }
        }
        self.copies = matches;
    }

    fn recent_changes(&mut self, cx: &mut Context<Self>) {
        if self.recent_task.is_some()
            || self.disk.is_empty()
            || self.status.partial
            || self.query.page != Page::Overview
        {
            return;
        }
        let disk = self.disk.index.clone();
        self.recent_task = Some(cx.spawn(async move |this, cx| {
            let (since, changes) = smol::unblock(move || {
                let week = days_ago(7);
                // Without a snapshot, use creation dates already in the index.
                // Leave the full check of Finder dates to the Changes page.
                if let Some(before) = history::before(week, &disk) {
                    let mut changes = history::differences(&disk, Some(&before), week);
                    changes.truncate(3);
                    (Some(before.scanned as u32), changes)
                } else {
                    let changes = disk
                        .large
                        .iter()
                        .copied()
                        .filter(|&id| disk[id].created >= week)
                        .take(3)
                        .map(|id| {
                            let n = &disk[id];
                            Difference {
                                id: Some(id),
                                path: disk.path(id),
                                kind: n.kind,
                                what: n.what,
                                before: 0,
                                after: n.bytes,
                            }
                        })
                        .collect();
                    (None, changes)
                }
            })
            .await;
            this.update(cx, |s, cx| {
                s.recent = changes;
                s.since = since;
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.recent_changes(cx);
        let (disk, copies, q) = (self.disk.clone(), self.copies.clone(), self.query.clone());
        let judged = self.judged.clone();
        let kinds = self.kinds.clone();
        self.work = Some(cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let mut disk = disk;
                let mut moved = None;
                let mut error = None;
                if let Some(folder) = q.page.folder(&disk)
                    && disk.outdated(folder)
                {
                    match scan::small_files(&disk, folder) {
                        Ok(small) => moved = Some(Arc::make_mut(&mut disk).show(small)),
                        Err(e) => error = Some(e.to_string()),
                    }
                }
                let mut changes = vec![];
                let mut compared = None;
                let rows = if q.page == Page::Changes {
                    let since = days_ago(q.period);
                    let before = history::before(since, &disk);
                    compared = before.as_ref().map(|index| index.scanned as u32);
                    changes = history::differences(&disk, before.as_ref(), since);
                    if !q.text.is_empty() {
                        let query = q.text.to_lowercase();
                        changes.retain(|item| place(&item.path).to_lowercase().contains(&query));
                    }
                    changed(&disk, &changes)
                } else {
                    q.rows(&disk, &copies, &judged)
                };
                let sum = match q.page {
                    Page::Skipped | Page::Changes | Page::Cleanup => 0,
                    Page::Duplicates => copies.extra,
                    _ => rows.iter().map(|&i| disk[i].bytes).sum(),
                };
                let newest = if let Page::Group(key) = q.page {
                    copies.groups[&key]
                        .iter()
                        .copied()
                        .max_by_key(|&id| disk[id].changed)
                } else {
                    None
                };
                let mut map = crate::views::Map::default();
                if q.page.mapped() {
                    let total = if q.page == Page::Overview && !q.filtered() {
                        disk.total()
                    } else {
                        sum
                    };
                    let kinds = kinds.get_or_init(|| crate::views::Map::kinds(&disk.index));
                    map = crate::views::Map::new(&disk, kinds, &rows, total);
                    if let Some(weights) = &judged.weights {
                        map.safe = report::inside(&disk, &judged.advice, weights, Verdict::Safe);
                        let first = crate::advice::up_to(Verdict::Unknown, &judged.advice);
                        let worst = if weights.fit(first.len()) {
                            Verdict::Unknown
                        } else {
                            Verdict::Check
                        };
                        map.could = report::inside(&disk, &judged.advice, weights, worst);
                    }
                }
                (
                    disk, moved, error, rows, changes, compared, sum, newest, map,
                )
            })
            .await;
            this.update(cx, |s, cx| {
                let (disk, moved, error, rows, changes, compared, sum, newest, map) = result;
                if let Some(e) = error
                    && s.panel.is_none()
                {
                    s.panel = Some(Panel::Error(format!(
                        "Couldn’t list the smaller files. {e}"
                    )));
                }
                s.stay(|s| {
                    if let Some(now) = &moved {
                        let before = s.disk.index.clone();
                        s.disk = disk;
                        s.follow(&before, s.copies.clone(), true, now);
                    }
                    let shown = rows.iter().copied();
                    s.picked.ids = shown.filter(|id| s.picked.ids.contains(id)).collect();
                    s.rows = Arc::new(rows);
                    s.changes = changes;
                    s.regroup();
                    move |id| moved.as_ref().map_or(Some(id), |now| now(id))
                });
                s.map = map;
                s.compared = compared;
                s.sum = sum;
                s.newest = newest;
                s.update_total();
                s.arrive();
                s.known = true;
                s.work = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn reset(&mut self, q: Query, scroll: Scroll) {
        self.field = TextField::default();
        self.field.insert(&q.text);
        self.query = q;
        self.picked = Default::default();
        self.rows = Arc::default();
        self.map = Default::default();
        self.review_safe = false;
        self.show_group = None;
        self.cleanup = Default::default();
        self.changes.clear();
        self.compared = None;
        self.sum = 0;
        self.newest = None;
        self.scroll = scroll;
        self.editing = false;
        self.work = None;
        self.known = false;
    }

    /// Whether there is nothing to show yet, not even from before.
    pub fn loading(&self) -> bool {
        self.work.is_some() && self.rows.is_empty() && !self.known
    }

    pub fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        let mut q = Query {
            page,
            period: 7,
            ..Default::default()
        };
        if page == Page::Generated {
            q.projects = Arc::new(match self.query.page {
                Page::Folder(id) if self.picked.ids.is_empty() => vec![id],
                _ => self.picked.ids.iter().copied().collect(),
            });
        }
        self.check_age(page);
        self.history.push((self.query.clone(), self.scroll.clone()));
        self.reset(q, Default::default());
        self.rebuild(cx);
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        if let Some((query, scroll)) = self.history.pop() {
            self.check_age(query.page);
            self.reset(query, scroll);
            self.rebuild(cx);
        }
    }

    fn check_age(&mut self, page: Page) {
        self.judge_when_ready =
            page == Page::Cleanup && (self.status.judging || self.status.partial);
        if page != Page::Cleanup || self.judge_when_ready {
            return;
        }
        // An automatic check can be fresh and still stop before Check first.
        let missing = self
            .judged
            .advice
            .iter()
            .enumerate()
            .rev()
            .find(|(_, a)| a.id != GONE && a.verdict <= Verdict::Check)
            .is_some_and(|(i, _)| {
                self.judged
                    .weights
                    .as_ref()
                    .and_then(|w| w.alone(i))
                    .is_none()
            });
        if missing
            || self
                .judged_at
                .is_none_or(|at| at.elapsed() > Duration::from_secs(60))
        {
            self.order(Order::Judge);
        }
    }

    // Weights refer to positions in the original judgement, even after a refresh removes rows.
    fn set_judged(&mut self, judged: Arc<Judged>) {
        self.by_id = judged
            .advice
            .iter()
            .enumerate()
            .filter(|(_, a)| a.id != GONE)
            .map(|(i, a)| (a.id, i))
            .collect();
        // Selecting an enclosing folder would take its only copies and managed stores too.
        self.manual.clear();
        for a in &judged.advice {
            if a.id != GONE && (a.verdict == Verdict::OnlyCopy || a.tool.is_some()) {
                let mut id = a.id;
                while self.manual.insert(id) {
                    id = self.disk[id].parent;
                }
            }
        }
        let safe = |i: usize| {
            let advice = &judged.advice[i];
            advice.verdict == Verdict::Safe
                && advice.id != GONE
                && !self.manual.contains(&advice.id)
        };
        self.review = judged
            .weights
            .as_ref()
            .and_then(|weights| weights.together((0..judged.advice.len()).filter(|&i| safe(i))));
        // Only the part already weighed can be promised. Shared blocks count once.
        self.could = judged.weights.as_ref().map_or(0, |weights| {
            weights.back(|i| {
                let a = &judged.advice[i];
                a.id != GONE && !a.standing().stays() && !self.manual.contains(&a.id)
            })
        });
        self.judged = judged;
        self.regroup();
        self.update_total();
    }

    pub fn advice(&self, id: u32) -> Option<&Advice> {
        self.by_id.get(&id).map(|&i| &self.judged.advice[i])
    }

    pub fn alone(&self, id: u32) -> Option<u64> {
        self.judged.weights.as_ref()?.alone(*self.by_id.get(&id)?)
    }

    pub fn movable(&self, id: u32) -> bool {
        self.selectable() && self.advice(id).is_none_or(|a| a.tool.is_none())
    }

    /// What this goes with, because someone chose something around it.
    pub fn goes_with(&self, id: u32) -> Option<u32> {
        // Pages without a choice can have rows for what isn't on the disk.
        let mut around = self.selectable().then(|| self.disk.above(id))?;
        around.find(|id| self.picked.ids.contains(id))
    }

    pub fn goes(&self, id: u32) -> bool {
        self.picked.ids.contains(&id) || self.goes_with(id).is_some()
    }

    fn update_total(&mut self) {
        let ids = self.picked.ids.iter().copied();
        let project = |id: &u32| {
            let project = self.disk.projects.get(id);
            project.is_some_and(|project| !project.generated.is_empty())
        };
        let projects = ids.clone().filter(project).count();
        // What is inside another one is already in the numbers for that.
        let alone: Vec<_> = ids.filter(|&id| self.goes_with(id).is_none()).collect();
        let bytes = alone.iter().map(|&id| self.disk[id].bytes).sum();
        let known = alone.iter().map(|id| self.by_id.get(id).copied());
        let known: Option<Vec<_>> = known.collect();
        let back = known.filter(|known| !known.is_empty()).and_then(|known| {
            let weights = self.judged.weights.as_ref()?;
            weights.together(known)
        });
        self.picked = Selection {
            count: alone.len(),
            bytes,
            back,
            projects,
            ..std::mem::take(&mut self.picked)
        };
    }

    pub fn current(&self) -> Option<u32> {
        let i = self.picked.cursor?;
        if self.query.page == Page::Cleanup {
            self.cleanup.visible.get(i)?.id
        } else {
            self.rows.get(i).copied()
        }
    }

    /// Moves to a row without choosing it. The next range starts there.
    pub fn point(&mut self, i: usize) {
        self.picked.cursor = Some(i);
        self.picked.anchor = Some(i);
    }

    pub fn select(&mut self, i: usize, toggle: bool, range: bool) {
        self.editing = false;
        if self.query.page == Page::Cleanup {
            return self.choose(i, toggle, range);
        }
        if !self.selectable() {
            return self.point(i);
        }
        let anchor = if range {
            self.picked.anchor.unwrap_or(i)
        } else {
            i
        };
        if !toggle {
            self.picked = Default::default();
        }
        self.picked.anchor = Some(anchor);
        self.picked.cursor = Some(i);
        for &id in &self.rows[anchor.min(i)..=anchor.max(i)] {
            let along = !range && self.goes_with(id).is_some();
            if !self.movable(id) || along || range && self.manual.contains(&id) {
                continue;
            }
            let yes = !toggle || range || !self.picked.ids.contains(&id);
            self.picked.set(id, yes);
        }
        self.update_total();
    }

    pub fn select_all(&mut self, keep: Option<u32>) {
        self.picked = Default::default();
        self.picked.ids.reserve(self.rows.len());
        for (i, &id) in self.rows.iter().enumerate() {
            let allowed = self.query.page != Page::Cleanup
                || self.advice(id).is_some_and(|a| a.verdict == Verdict::Safe);
            if allowed && Some(id) != keep && !self.manual.contains(&id) {
                self.picked.set(id, true);
                self.picked.cursor.get_or_insert(i);
            }
        }
        if self.query.page == Page::Cleanup {
            self.picked.cursor = self.cleanup.visible.iter().position(|line| {
                line.id.map_or_else(
                    || {
                        self.group_choice(&self.cleanup.groups[line.group])
                            .is_some_and(|on| on == Toggled::True)
                    },
                    |id| self.picked.ids.contains(&id),
                )
            });
        }
        self.picked.anchor = self.picked.cursor;
        self.update_total();
    }
}

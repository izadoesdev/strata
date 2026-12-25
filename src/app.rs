//! Window state. Only the visible rows are drawn. A pending query leaves the old rows usable.
use crate::{
    commands::*,
    engine::{Engine, Event, Judged, Matches, Order, Status},
    field::TextField,
    index::{Listing, Type},
    journal::Outcome,
    kind::Kind,
    mac, scan,
    text::{days_ago, place},
};
use gpui::{prelude::*, *};
use std::{cmp::Reverse, collections::HashSet, path::PathBuf, sync::Arc, time::Duration};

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
    pub sort: Sort,
    pub reverse: bool,
    pub projects: Arc<Vec<u32>>,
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

    fn rows(&self, disk: &Listing, copies: &Matches) -> Vec<u32> {
        use Page::*;
        let mut ids = match self.page {
            Overview => disk.highlights.clone(),
            Large => disk.large.clone(),
            Category(k) => disk.by_kind[k as usize].clone(),
            Browse => disk.roots.clone(),
            Folder(id) => disk
                .contents(id)
                .into_iter()
                .filter(|&i| disk[i].ty != Type::Small)
                .collect(),
            Cleanup => disk.suggestions.clone(),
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
                Sort::Size if matches!(self.page, Overview | Large | Category(_)) => {}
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

fn remap(id: &mut u32, now: &impl Fn(u32) -> Option<u32>) -> bool {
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
    pub bytes: u64,
    pub projects: usize,
    pub cursor: Option<usize>,
    anchor: Option<usize>,
}

impl Selection {
    fn set(&mut self, disk: &Listing, id: u32, yes: bool) {
        let project = usize::from(
            disk.projects
                .get(&id)
                .is_some_and(|p| !p.generated.is_empty()),
        );
        if yes && self.ids.insert(id) {
            self.bytes += disk[id].bytes;
            self.projects += project;
        }
        if !yes && self.ids.remove(&id) {
            self.bytes -= disk[id].bytes;
            self.projects -= project;
        }
    }
}

pub enum Panel {
    Menu(Vec<Cmd>, Point<Pixels>),
    Palette,
    Usage,
    Planning,
    Confirm(Vec<u32>, u64),
    Moving,
    Error(String),
    Failed(Outcome),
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
    pub history: Vec<(Query, UniformListScrollHandle)>,
    pub rows: Arc<Vec<u32>>,
    pub scroll: UniformListScrollHandle,
    pub picked: Selection,
    pub panel: Option<Panel>,
    pub menu_index: usize,
    pub menu_scroll: UniformListScrollHandle,
    pub focus: Option<FocusHandle>,
    pub editing: bool,
    pub field: TextField,
    pub search: TextField,
    pub work: Option<Task<()>>,
    pub operation: Option<Task<()>>,
    pub threshold: u64,
    pub review: u64,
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
                .is_none_or(|s| !matches!(s.read(cx).panel, Some(Panel::Moving)))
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
                    self.review = 0;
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
                    let before = self.disk.index.clone();
                    let empty = index.is_empty();
                    let map = Arc::make_mut(&mut self.disk).update(index, moved);
                    self.follow(
                        &before,
                        matches,
                        true,
                        |id| if empty { None } else { map(id) },
                    );
                    self.judged = judged;
                    self.failure = None;
                    rebuild = true;
                }
                Event::Matches(matches) => {
                    let before = self.disk.index.clone();
                    self.follow(&before, matches, false, Some);
                    rebuild |= matches!(self.query.page, Page::Group(_) | Page::Duplicates);
                }
                Event::Judged(judged) => self.judged = judged,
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
                    self.status = status;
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

    fn follow(
        &mut self,
        before: &crate::index::Index,
        matches: Arc<Matches>,
        files_changed: bool,
        now: impl Fn(u32) -> Option<u32>,
    ) {
        if matches!(self.panel, Some(Panel::Planning | Panel::Confirm(..))) {
            self.operation = None;
            self.panel = Some(Panel::Error(
                "The results changed. Review your selection and try again.".into(),
            ));
        }
        let prior = self.query.page;
        for q in std::iter::once(&mut self.query).chain(self.history.iter_mut().map(|(q, _)| q)) {
            q.follow(before, &self.copies, &matches, &now);
        }
        if !files_changed && !matches!(prior, Page::Duplicates | Page::Group(_)) {
            self.copies = matches;
            return;
        }
        self.newest = None;
        if prior == Page::Skipped
            || matches!(
                (prior, self.query.page),
                (Page::Group(_), Page::Duplicates) | (Page::Folder(_), Page::Browse)
            )
        {
            self.rows = Arc::default();
            self.picked = Default::default();
        } else {
            let mut next = Selection::default();
            next.ids.reserve(self.picked.ids.len());
            let mut pos = 0;
            let mut index = 0;
            Arc::make_mut(&mut self.rows).retain_mut(|id| {
                let i = index;
                index += 1;
                let chosen = !self.picked.ids.is_empty() && self.picked.ids.contains(id);
                if !remap(id, &now) || prior == Page::Duplicates && !matches.groups.contains_key(id)
                {
                    return false;
                }
                if chosen {
                    next.set(&self.disk, *id, true);
                }
                if self.picked.cursor == Some(i) {
                    next.cursor = Some(pos);
                }
                if self.picked.anchor == Some(i) {
                    next.anchor = Some(pos);
                }
                pos += 1;
                true
            });
            self.picked = next;
        }
        self.copies = matches;
    }

    pub fn rebuild(&mut self, cx: &mut Context<Self>) {
        let (disk, copies, q) = (self.disk.clone(), self.copies.clone(), self.query.clone());
        self.work = Some(cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let mut disk = disk;
                let mut moved = None;
                let mut error = None;
                if let Page::Folder(folder) = q.page
                    && disk.outdated(folder)
                {
                    match scan::small_files(&disk, folder) {
                        Ok(small) => moved = Some(Arc::make_mut(&mut disk).show(small)),
                        Err(e) => error = Some(e.to_string()),
                    }
                }
                let rows = q.rows(&disk, &copies);
                let review = disk.suggestions.iter().map(|&id| disk[id].bytes).sum();
                let sum = match q.page {
                    Page::Skipped => 0,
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
                (disk, moved, error, rows, review, sum, newest)
            })
            .await;
            this.update(cx, |s, cx| {
                let (disk, moved, error, rows, review, sum, newest) = result;
                if let Some(now) = moved {
                    let before = s.disk.index.clone();
                    s.disk = disk;
                    s.follow(&before, s.copies.clone(), true, now);
                }
                if let Some(e) = error
                    && s.panel.is_none()
                {
                    s.panel = Some(Panel::Error(format!(
                        "Couldn’t list the smaller files. {e}"
                    )));
                }
                let cursor = s.current();
                let anchor = s.picked.anchor.and_then(|i| s.rows.get(i)).copied();
                if (cursor.is_some() || anchor.is_some() || !s.picked.ids.is_empty())
                    && *s.rows != rows
                {
                    let mut next = Selection::default();
                    next.ids.reserve(s.picked.ids.len());
                    for (i, &id) in rows.iter().enumerate() {
                        if cursor == Some(id) {
                            next.cursor = Some(i);
                        }
                        if anchor == Some(id) {
                            next.anchor = Some(i);
                        }
                        if s.picked.ids.contains(&id) {
                            next.set(&s.disk, id, true);
                        }
                    }
                    s.picked = next;
                }
                s.rows = Arc::new(rows);
                s.review = review;
                s.sum = sum;
                s.newest = newest;
                s.work = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn reset(&mut self, q: Query, scroll: UniformListScrollHandle) {
        self.field = TextField::default();
        self.field.insert(&q.text);
        self.query = q;
        self.picked = Default::default();
        self.rows = Arc::default();
        self.sum = 0;
        self.newest = None;
        self.scroll = scroll;
        self.editing = false;
        self.work = None;
    }

    pub fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        let mut q = Query {
            page,
            ..Default::default()
        };
        if page == Page::Generated {
            q.projects = Arc::new(match self.query.page {
                Page::Folder(id) if self.picked.ids.is_empty() => vec![id],
                _ => self.picked.ids.iter().copied().collect(),
            });
        }
        self.history.push((self.query.clone(), self.scroll.clone()));
        self.reset(q, Default::default());
        self.rebuild(cx);
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        if let Some((query, scroll)) = self.history.pop() {
            self.reset(query, scroll);
            self.rebuild(cx);
        }
    }

    pub fn current(&self) -> Option<u32> {
        self.picked.cursor.and_then(|i| self.rows.get(i).copied())
    }

    pub fn select(&mut self, i: usize, toggle: bool, range: bool) {
        self.editing = false;
        if !self.selectable() {
            self.picked.cursor = Some(i);
            return;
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
            self.picked.set(
                &self.disk,
                id,
                !toggle || range || !self.picked.ids.contains(&id),
            );
        }
    }

    pub fn select_all(&mut self, keep: Option<u32>) {
        self.picked = Default::default();
        self.picked.ids.reserve(self.rows.len());
        for (i, &id) in self.rows.iter().enumerate() {
            if Some(id) != keep {
                self.picked.set(&self.disk, id, true);
                self.picked.cursor.get_or_insert(i);
            }
        }
        self.picked.anchor = self.picked.cursor;
    }
}

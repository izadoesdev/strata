mod art;
mod bulk;
mod cache;
mod cli;
mod commands;
mod duplicates;
mod kind;
mod scan;
mod trash;
mod ui;

use commands::{Command, PaletteState, Selection};
use gpui::{prelude::*, *};
use kind::Kind;
use scan::{Index, Progress};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

const AUTO_MIN: u64 = 10_000_000;

unsafe extern "C" {
    fn strata_auto_check() -> bool;
    fn strata_set_auto_check(enabled: bool);
}

#[derive(Copy, Clone, PartialEq, Eq, Default, Debug)]
enum Page {
    #[default]
    Overview,
    Browse,
    Folder(u32),
    Category(Kind),
    Review,
    Worktrees,
    Repos,
    Large,
    Duplicates,
    Matches(u32),
    Skipped,
}

#[derive(Copy, Clone, PartialEq, Eq, Default)]
enum Sort {
    Name,
    Last,
    #[default]
    Size,
}

#[derive(Default)]
struct View {
    page: Page,
    sort: Sort,
    reverse: bool,
    query: String,
    min_bytes: u64,
    idle_days: u32,
    projects: Vec<u32>,
    show_usage: bool,
    selected: Option<usize>,
    scroll: UniformListScrollHandle,
}

struct Job {
    progress: Arc<Progress>,
    start: Instant,
    hash: bool,
    result: smol::channel::Receiver<ScanResult>,
}

type ScanResult = Result<Outcome, String>;
enum Outcome {
    Scanned(Arc<Index>),
    Hashed { min: u64, failed: u64 },
}

impl Job {
    fn scan(paths: Vec<PathBuf>) -> Self {
        Self::spawn(false, move |worker| {
            scan::prepare().map_err(|e| {
                format!("Could not disable cloud downloads or access time writes. {e}")
            })?;
            scan::scan(&paths, worker).map(|index| Outcome::Scanned(Arc::new(index)))
        })
    }

    fn spawn(hash: bool, work: impl FnOnce(&Arc<Progress>) -> ScanResult + Send + 'static) -> Self {
        let (tx, result) = smol::channel::bounded(1);
        let progress = Arc::new(Progress::live());
        let worker = progress.clone();
        let start = Instant::now();
        std::thread::spawn(move || {
            tx.send_blocking(work(&worker)).ok();
        });
        Self {
            progress,
            start,
            hash,
            result,
        }
    }
}

#[derive(Clone, Default)]
struct Matches {
    groups: HashMap<u32, Vec<u32>>,
    failed: u64,
    min: u64,
    extra: u64,
    partial: bool,
    stats: Arc<cache::Stats>,
    elapsed: Duration,
}

impl Matches {
    fn add(&mut self, index: &Index, group: Vec<u32>) {
        let id = group[0];
        self.extra = self
            .extra
            .saturating_add(index[id].size.saturating_mul(group.len() as u64 - 1));
        self.groups.insert(id, group);
    }
}

enum Target {
    Item(u32),
    Live(PathBuf),
}

struct Strata {
    paths: Vec<PathBuf>,
    data: Arc<Index>,
    job: Option<Job>,
    notice: Option<String>,
    matches: Arc<Matches>,
    auto_check: bool,
    view: View,
    history: Vec<View>,
    rows: Vec<u32>,
    filter_task: Option<Task<()>>,
    searching: bool,
    replace: bool,
    menu: Option<(Point<Pixels>, Target)>,
    palette: Option<PaletteState>,
    selection: Selection,
    moving: bool,
    nav: bool,
    focus: FocusHandle,
    icons: art::Icons,
    font: Font,
}

impl Strata {
    fn new(paths: Vec<PathBuf>, initial: Job, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let mut font = font(".SystemUIFont");
        font.features = FontFeatures(Arc::new(vec![("tnum".into(), 1)]));
        let mut app = Self {
            focus,
            font,
            icons: Default::default(),
            paths,
            data: Default::default(),
            job: None,
            notice: None,
            matches: Default::default(),
            auto_check: unsafe { strata_auto_check() },
            view: Default::default(),
            history: vec![],
            rows: vec![],
            filter_task: None,
            searching: false,
            replace: false,
            menu: None,
            palette: None,
            selection: Default::default(),
            moving: false,
            nav: false,
        };
        app.watch(initial, cx);
        app
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        self.nav = false;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Scan selected locations".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && !paths.is_empty()
            {
                this.update(cx, |s, cx| s.change_paths(paths, cx)).ok();
            }
        })
        .detach();
    }

    fn change_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.stop(cx);
        self.paths = paths;
        self.data = Default::default();
        self.matches = Default::default();
        self.history.clear();
        self.go(Page::Overview, cx);
        self.rescan(cx);
    }

    fn scanning(&self) -> bool {
        self.job.as_ref().is_some_and(|job| !job.hash)
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = self.job.take() {
            job.progress.cancel.store(true, Relaxed);
            if job.hash {
                self.publish_matches(&job.progress, cx);
                if self.view.page == Page::Duplicates {
                    self.refresh(cx);
                }
            }
            self.notice = Some(
                if job.hash {
                    "Check stopped · Verified matches kept"
                } else if self.data.count() > 0 {
                    "Scan stopped · Showing previous results"
                } else {
                    "Scan stopped"
                }
                .into(),
            );
            cx.notify();
        }
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
        self.clear_selection();
        self.notice = None;
        self.watch(Job::scan(self.paths.clone()), cx);
    }

    fn check_size(&mut self, min: u64, cx: &mut Context<Self>) {
        if self.scanning() || self.view.page != Page::Duplicates {
            return;
        }
        let previous = self.matches.min;
        if previous == 0 || (self.matches.partial && self.job.is_none()) {
            self.check_duplicates(min, cx);
            return;
        }
        self.view.min_bytes = if min > previous { min } else { 0 };
        if min < previous {
            // Equal-size files never span bands. Finish the current band, then extend downwards.
            let matches = Arc::make_mut(&mut self.matches);
            matches.min = min;
            matches.partial = true;
            if self.job.is_none() {
                self.check_band(min, previous, cx);
            }
        }
        self.reorder(cx);
    }

    fn check_duplicates(&mut self, min: u64, cx: &mut Context<Self>) {
        if self.job.is_some() || self.data.files == 0 {
            return;
        }
        if matches!(self.view.page, Page::Matches(_)) {
            self.go(Page::Duplicates, cx);
        }
        self.matches = Arc::new(Matches {
            min,
            partial: true,
            ..Default::default()
        });
        self.history.retain(|v| !matches!(v.page, Page::Matches(_)));
        if self.view.page == Page::Duplicates {
            self.notice = None;
            self.view.min_bytes = 0;
            self.reorder(cx);
        }
        self.check_band(min, u64::MAX, cx);
    }

    fn check_band(&mut self, min: u64, end: u64, cx: &mut Context<Self>) {
        let stats = self.matches.stats.clone();
        let background = self.view.page != Page::Duplicates;
        let index = self.data.clone();
        let job = Job::spawn(true, move |worker| {
            let files = index.candidates(min..end);
            worker.candidates.store(files.len() as u64, Relaxed);
            let cache = cache::Cache::open(stats);
            let failed = duplicates::find_streaming(
                files,
                |id| index.path(id),
                &cache,
                &worker.cancel,
                &worker.count,
                min == AUTO_MIN && background,
                |group| worker.verified.lock().unwrap().push(group),
            );
            Ok(Outcome::Hashed { min, failed })
        });
        self.watch(job, cx);
    }

    fn watch(&mut self, job: Job, cx: &mut Context<Self>) {
        let progress = job.progress.clone();
        let rx = job.result.clone();
        let hash = job.hash;
        self.job = Some(job);
        if let Ok(result) = rx.try_recv() {
            return self.accept(result, cx);
        }
        cx.spawn(async move |this, cx| {
            loop {
                let ready = smol::future::or(async { Some(rx.recv().await) }, async {
                    Timer::after(Duration::from_millis(120)).await;
                    None
                })
                .await;
                let Some(result) = ready else {
                    if progress.cancel.load(Relaxed)
                        || this
                            .update(cx, |s, cx| {
                                if hash && s.filter_task.is_none() && s.menu.is_none() {
                                    s.publish_matches(&progress, cx);
                                }
                                cx.notify();
                            })
                            .is_err()
                    {
                        break;
                    }
                    continue;
                };
                let result = result.unwrap_or_else(|_| Err("Scan interrupted".into()));
                this.update(cx, |s, cx| {
                    if !s
                        .job
                        .as_ref()
                        .is_some_and(|j| Arc::ptr_eq(&j.progress, &progress))
                    {
                        return;
                    }
                    s.accept(result, cx);
                })
                .ok();
                break;
            }
        })
        .detach();
        cx.notify();
    }

    fn publish_matches(&mut self, progress: &Progress, cx: &mut Context<Self>) {
        let groups = std::mem::take(&mut *progress.verified.lock().unwrap());
        if groups.is_empty() {
            return;
        }
        // Append live results so a group never moves under the pointer. Sort once at completion.
        let list = self.view.page == Page::Duplicates;
        let append = list
            && self.view.query.is_empty()
            && self.view.sort == Sort::Size
            && !self.view.reverse;
        let matches = Arc::make_mut(&mut self.matches);
        for group in groups {
            if append && self.data[group[0]].size >= self.view.min_bytes {
                self.rows.push(group[0]);
            }
            matches.add(&self.data, group);
        }
        if list && !append {
            self.refresh(cx)
        }
    }

    fn accept(&mut self, result: ScanResult, cx: &mut Context<Self>) {
        if let Some(job) = self.job.take()
            && job.hash
        {
            self.publish_matches(&job.progress, cx);
            Arc::make_mut(&mut self.matches).elapsed += job.start.elapsed();
        }
        match result {
            Ok(Outcome::Scanned(index)) => {
                self.data = index;
                self.matches = Default::default();
                self.history.clear();
                if !self.view.projects.is_empty()
                    || matches!(
                        self.view.page,
                        Page::Folder(_) | Page::Matches(_) | Page::Skipped
                    )
                {
                    self.view = View::default();
                }
                self.view.scroll = Default::default();
                if self.view.page == Page::Duplicates {
                    self.view.min_bytes = 0;
                }
                self.reset(cx);
                if self.auto_check && !self.data.stopped {
                    self.check_duplicates(AUTO_MIN, cx);
                }
            }
            Ok(Outcome::Hashed { min, failed }) => {
                let matches = Arc::make_mut(&mut self.matches);
                matches.failed += failed;
                let requested = matches.min;
                matches.partial = requested < min;
                if requested < min {
                    return self.check_band(requested, min, cx);
                }
                if self.view.page == Page::Duplicates {
                    self.refresh(cx);
                }
            }
            Err(e) => self.notice = Some(e),
        }
        cx.notify()
    }

    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.push_view(
            View {
                page,
                ..Default::default()
            },
            cx,
        )
    }
    fn push_view(&mut self, view: View, cx: &mut Context<Self>) {
        let prev = std::mem::replace(&mut self.view, view);
        if (prev.page != self.view.page || prev.projects != self.view.projects)
            && self.data.count() > 0
        {
            self.history.push(prev)
        }
        self.reset(cx);
    }
    fn back(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.history.pop() {
            self.view = view;
            self.reset(cx);
        }
    }
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        self.nav = false;
        self.searching = false;
        self.replace = false;
        self.refresh(cx);
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.clear_selection();
        let page = self.view.page;
        let data = &self.data;
        let ids = match page {
            Page::Overview => data.highlights.clone(),
            Page::Browse => data.roots.clone(),
            Page::Folder(id) => data[id].children.clone().collect(),
            Page::Review if !self.view.projects.is_empty() => {
                let mut ids: Vec<_> = self
                    .view
                    .projects
                    .iter()
                    .flat_map(|i| data.projects[i].generated.iter().copied())
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                ids
            }
            Page::Review => data.suggestions.keys().copied().collect(),
            Page::Worktrees => data.worktrees.clone(),
            Page::Repos => data.repos.clone(),
            Page::Large => data.large.clone(),
            Page::Category(k) => data.by_kind[k as usize].clone(),
            Page::Duplicates => self.matches.groups.keys().copied().collect(),
            Page::Matches(id) => self.matches.groups.get(&id).cloned().unwrap_or_default(),
            Page::Skipped => (0..data.errors.len() as u32).collect(),
        };
        let query = self.view.query.to_lowercase();
        let sort = self.view.sort;
        let reverse = self.view.reverse;
        let min_bytes = self.view.min_bytes;
        let cutoff = (self.view.idle_days > 0).then(|| scan::last_used_before(self.view.idle_days));
        let data = data.clone();
        let matches = self.matches.clone();
        let work = move |mut ids: Vec<u32>| {
            if page == Page::Duplicates && min_bytes > 0 {
                ids.retain(|&i| data[i].size >= min_bytes);
            } else if min_bytes > 0 || cutoff.is_some() {
                ids.retain(|&i| data[i].bytes >= min_bytes && data[i].idle_before(cutoff));
            }
            if !query.is_empty() {
                ids.retain(|&i| {
                    if page == Page::Skipped {
                        return data.errors[i as usize]
                            .0
                            .to_string_lossy()
                            .to_lowercase()
                            .contains(&query);
                    }
                    if data
                        .name(i)
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&query)
                    {
                        return true;
                    }
                    if matches!(page, Page::Category(_)) {
                        return false;
                    }
                    if page == Page::Duplicates {
                        return matches.groups[&i]
                            .iter()
                            .any(|&j| display_path(&data.path(j)).to_lowercase().contains(&query));
                    }
                    display_path(&data.path(i)).to_lowercase().contains(&query)
                })
            }
            if page != Page::Skipped {
                match sort {
                    Sort::Size
                        if matches!(page, Page::Overview | Page::Category(_) | Page::Large) => {}
                    Sort::Size if page == Page::Duplicates => {
                        ids.sort_unstable_by_key(|&i| std::cmp::Reverse(data[i].size))
                    }
                    Sort::Size => ids.sort_unstable_by_key(|&i| std::cmp::Reverse(data[i].bytes)),
                    Sort::Name => ids.sort_unstable_by(|&a, &b| data.name(a).cmp(data.name(b))),
                    Sort::Last => ids.sort_unstable_by_key(|&i| data[i].last),
                }
            }
            if reverse {
                ids.reverse()
            }
            ids
        };
        self.filter_task = None;
        let typing = !self.view.query.is_empty();
        if ids.len() > 40_000
            && (self.view.sort != Sort::Size
                || !self.view.query.is_empty()
                || min_bytes > 0
                || cutoff.is_some())
        {
            self.rows.clear();
            self.filter_task = Some(cx.spawn(async move |this, cx| {
                if typing {
                    Timer::after(Duration::from_millis(65)).await;
                }
                let rows = smol::unblock(move || work(ids)).await;
                this.update(cx, |s, cx| {
                    s.rows = rows;
                    s.filter_task = None;
                    cx.notify()
                })
                .ok();
            }));
        } else {
            self.rows = work(ids)
        }
        cx.notify();
    }
    fn reorder(&mut self, cx: &mut Context<Self>) {
        self.view.scroll = Default::default();
        self.refresh(cx);
    }

    fn path(&self, i: u32) -> PathBuf {
        if self.view.page == Page::Skipped {
            self.data.errors[i as usize].0.clone()
        } else {
            self.data.path(i)
        }
    }
    fn enter(&mut self, i: u32, cx: &mut Context<Self>) {
        if self.view.page == Page::Duplicates {
            self.go(Page::Matches(i), cx)
        } else if self.view.page != Page::Skipped && self.data[i].dir() {
            self.go(Page::Folder(i), cx)
        } else {
            cx.reveal_path(&self.path(i))
        }
    }

    fn key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        if self.palette.is_some() && !k.modifiers.platform {
            return self.palette_key(k, w, cx);
        }
        let selected = self.view.selected.and_then(|i| self.rows.get(i)).copied();
        let key = k.key.as_str();
        if k.modifiers.platform {
            match key {
                "v" => {
                    if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        self.searching = true;
                        if self.replace {
                            self.view.query.clear()
                        }
                        self.view
                            .query
                            .push_str(s.lines().next().unwrap_or("").trim());
                    }
                }
                _ => return,
            }
        } else if !k.modifiers.control {
            match key {
                "escape" if self.nav || self.menu.is_some() => {
                    self.nav = false;
                    self.menu = None;
                    cx.notify();
                    return;
                }
                "escape" if self.view.show_usage => {
                    self.view.show_usage = false;
                    cx.notify();
                    return;
                }
                "escape" if self.selection.count > 0 => {
                    self.clear_selection();
                    cx.notify();
                    return;
                }
                "escape" if self.searching || !self.view.query.is_empty() => {
                    self.searching = false;
                    self.view.query.clear()
                }
                "escape" | "left" => return self.back(cx),
                "delete" | "backspace" if !self.searching => return self.back(cx),
                "backspace" => {
                    if self.replace {
                        self.view.query.clear()
                    } else {
                        self.view.query.pop();
                    }
                }
                "space" if !self.searching && self.view.selected.is_some() => {
                    self.select(self.view.selected.unwrap(), true, false);
                    cx.notify();
                    return;
                }
                "enter" | "right" => {
                    if let Some(i) = selected.or(self.rows.first().copied()) {
                        self.enter(i, cx)
                    }
                    return;
                }
                "up" | "down" if !self.rows.is_empty() => {
                    let down = key == "down";
                    let i = self.view.selected.map_or(0, |i| {
                        if down {
                            (i + 1).min(self.rows.len() - 1)
                        } else {
                            i.saturating_sub(1)
                        }
                    });
                    self.select(i, false, k.modifiers.shift);
                    self.view.scroll.scroll_to_item(
                        i,
                        if down {
                            ScrollStrategy::Bottom
                        } else {
                            ScrollStrategy::Top
                        },
                    );
                    self.menu = None;
                    cx.notify();
                    return;
                }
                "/" if !self.searching => {
                    self.searching = true;
                    cx.notify();
                    return;
                }
                _ => {
                    let Some(s) = &k.key_char else { return };
                    if s.chars()
                        .any(|c| c.is_control() || ('\u{f700}'..='\u{f8ff}').contains(&c))
                    {
                        return;
                    }
                    self.searching = true;
                    if self.replace {
                        self.view.query.clear()
                    }
                    self.view.query.push_str(s);
                }
            }
        } else {
            return;
        }
        self.replace = false;
        self.reorder(cx);
    }
}

fn display_path(path: &Path) -> String {
    let path = if let Ok(tail) = path.strip_prefix(scan::DATA) {
        Path::new("/").join(tail)
    } else {
        path.to_owned()
    };
    static HOME: std::sync::LazyLock<PathBuf> =
        std::sync::LazyLock::new(|| std::env::home_dir().unwrap_or_default());
    if let Ok(p) = path.strip_prefix(&*HOME) {
        return Path::new("~").join(p).to_string_lossy().into_owned();
    }
    path.to_string_lossy().into_owned()
}

actions!(strata, [Quit, Minimize, Hide]);
fn main() {
    if cli::run() {
        return;
    }
    let mut paths: Vec<_> = std::env::args_os()
        .skip(if std::env::args_os().nth(1).is_some_and(|s| s == "open") {
            2
        } else {
            1
        })
        .filter(|s| !s.as_encoded_bytes().starts_with(b"-psn_"))
        .map(|path| std::path::absolute(&path).unwrap_or_else(|_| path.into()))
        .collect();
    if paths.is_empty() {
        paths.push(PathBuf::from("/"))
    }
    // AppKit can wait on macOS window restoration before the launch callback.
    let initial = Job::scan(paths.clone());
    Application::new().run(move |cx| {
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("cmd-m", Minimize, None),
        ]);
        let mut menus = vec![Menu {
            name: "Strata".into(),
            items: vec![
                MenuItem::action("Hide Strata", Hide),
                MenuItem::separator(),
                MenuItem::action("Quit Strata", Quit),
            ],
        }];
        menus.extend(Command::menus(cx));
        menus.push(Menu {
            name: "Window".into(),
            items: vec![MenuItem::action("Minimize", Minimize)],
        });
        cx.set_menus(menus);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(760.), px(540.)), cx);
        cx.open_window(
            WindowOptions {
                // AppKit can send reentrant key-window events while restoring windows.
                // GPUI's activate_window queues the first presentation on the main executor.
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(380.), px(348.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Strata".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(18.))),
                }),
                ..Default::default()
            },
            |w, cx| {
                w.activate_window();
                cx.new(|cx| Strata::new(paths, initial, w, cx))
            },
        )
        .expect("Cannot open Strata");
        cx.activate(true);
    });
}

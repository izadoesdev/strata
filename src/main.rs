mod art;
mod bulk;
mod duplicates;
mod kind;
mod scan;
mod ui;

use gpui::{prelude::*, *};
use kind::Kind;
use scan::{Index, Progress};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

#[derive(Copy, Clone, PartialEq, Eq, Default)]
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
    selected: Option<usize>,
    scroll: UniformListScrollHandle,
}

struct Job {
    progress: Arc<Progress>,
    start: Instant,
    hash: bool,
}

#[derive(Default)]
struct Matches {
    groups: HashMap<u32, Vec<u32>>,
    failed: u64,
    min: u64,
}

struct Strata {
    paths: Vec<PathBuf>,
    data: Arc<Index>,
    job: Option<Job>,
    notice: Option<String>,
    matches: Arc<Matches>,
    hashes: Arc<duplicates::Cache>,
    view: View,
    history: Vec<View>,
    rows: Vec<u32>,
    filter_task: Option<Task<()>>,
    searching: bool,
    replace: bool,
    menu: Option<(Point<Pixels>, u32)>,
    nav: bool,
    focus: FocusHandle,
    icons: art::Icons,
    font: Font,
}

impl Strata {
    fn new(paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            hashes: Default::default(),
            view: Default::default(),
            history: vec![],
            rows: vec![],
            filter_task: None,
            searching: false,
            replace: false,
            menu: None,
            nav: false,
        };
        app.start(None, cx);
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
        self.paths = paths;
        self.hashes = Default::default();
        self.data = Default::default();
        self.matches = Default::default();
        self.history.clear();
        self.go(Page::Overview, cx);
        self.start(None, cx);
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = self.job.take() {
            job.progress.cancel.store(true, Relaxed);
            self.notice = Some(
                if job.hash {
                    "Hash check stopped"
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

    fn start(&mut self, minimum: Option<u64>, cx: &mut Context<Self>) {
        self.stop(cx);
        if let Err(e) = scan::prepare() {
            self.notice = Some(format!(
                "Could not disable cloud downloads or access time writes. {e}"
            ));
            cx.notify();
            return;
        }
        self.notice = None;
        self.menu = None;
        let progress = Arc::new(Progress::default());
        self.job = Some(Job {
            progress: progress.clone(),
            start: Instant::now(),
            hash: minimum.is_some(),
        });
        let paths = self.paths.clone();
        let old = minimum.map(|_| self.data.clone());
        let worker = progress.clone();
        let hashes = self.hashes.clone();
        let (tx, rx) = smol::channel::bounded(1);
        std::thread::spawn(move || {
            let result = if let (Some(min), Some(index)) = (minimum, old) {
                let files = index.candidates(min);
                let (groups, failed) = duplicates::find(
                    files,
                    |id| index.path(id),
                    &hashes,
                    &worker.cancel,
                    &worker.count,
                );
                let groups = groups.into_iter().map(|ids| (ids[0], ids)).collect();
                Ok((
                    index,
                    Arc::new(Matches {
                        groups,
                        failed,
                        min,
                    }),
                ))
            } else {
                scan::scan(&paths, &worker).map(|index| (Arc::new(index), Arc::default()))
            };
            tx.send_blocking(result).ok();
        });
        cx.spawn(async move |this, cx| {
            loop {
                let ready = smol::future::or(async { Some(rx.recv().await) }, async {
                    Timer::after(Duration::from_millis(120)).await;
                    None
                })
                .await;
                let Some(result) = ready else {
                    if progress.cancel.load(Relaxed)
                        || this.update(cx, |_, cx| cx.notify()).is_err()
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
                    s.job = None;
                    match result {
                        Ok((index, matches)) => {
                            s.data = index;
                            s.matches = matches;
                            if minimum.is_none() {
                                s.history.clear();
                                let page = match s.view.page {
                                    Page::Folder(_) | Page::Matches(_) | Page::Skipped => {
                                        Page::Overview
                                    }
                                    other => other,
                                };
                                if s.view.page == page {
                                    s.view.scroll = Default::default();
                                    s.view.selected = None;
                                } else {
                                    s.view = View {
                                        page,
                                        ..Default::default()
                                    };
                                }
                                s.reset(cx);
                            } else if s.view.page == Page::Duplicates {
                                s.refresh(cx);
                            }
                        }
                        Err(e) => s.notice = Some(e),
                    }
                    cx.notify();
                })
                .ok();
                break;
            }
        })
        .detach();
        cx.notify();
    }

    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        let prev = std::mem::replace(
            &mut self.view,
            View {
                page,
                ..Default::default()
            },
        );
        if prev.page != page && self.data.count() > 0 {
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
        let page = self.view.page;
        let data = &self.data;
        let ids = match page {
            Page::Overview => data.highlights.clone(),
            Page::Browse => data.roots.clone(),
            Page::Folder(id) => data[id].children.clone().collect(),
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
        let data = data.clone();
        let matches = self.matches.clone();
        let work = move |mut ids: Vec<u32>| {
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
        if ids.len() > 40_000 && (self.view.sort != Sort::Size || !self.view.query.is_empty()) {
            self.rows.clear();
            self.filter_task = Some(cx.spawn(async move |this, cx| {
                Timer::after(Duration::from_millis(120)).await;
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
        self.view.selected = None;
        self.menu = None;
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

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        let selected = self.view.selected.and_then(|i| self.rows.get(i)).copied();
        let key = k.key.as_str();
        if k.modifiers.platform {
            match key {
                "f" => {
                    self.searching = true;
                    self.replace = true;
                    cx.notify();
                    return;
                }
                "a" if self.searching => {
                    self.replace = true;
                    cx.notify();
                    return;
                }
                "c" if self.searching && self.replace => {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.view.query.clone()));
                    return;
                }
                "c" => {
                    if let Some(i) = selected {
                        self.copy(i, cx)
                    }
                    return;
                }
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
                "[" => return self.back(cx),
                "r" if k.modifiers.shift => {
                    if let Some(i) = selected {
                        cx.reveal_path(&self.path(i))
                    }
                    return;
                }
                "1" | "2" | "3" | "4" | "5" | "6" | "7" => {
                    return self.go(ui::PAGES[(key.as_bytes()[0] - b'1') as usize], cx);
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
                    self.view.selected = Some(i);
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

    fn copy(&mut self, i: u32, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.path(i).to_string_lossy().into_owned(),
        ));
        self.menu = None;
        cx.notify();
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

actions!(strata, [Quit, Minimize, Hide, Choose, Rescan]);
fn main() {
    let mut paths: Vec<_> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect();
    if paths.is_empty() {
        paths.push(PathBuf::from("/"))
    }
    Application::new().run(move |cx| {
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("cmd-o", Choose, None),
            KeyBinding::new("cmd-r", Rescan, None),
        ]);
        cx.set_menus(vec![
            Menu {
                name: "Strata".into(),
                items: vec![
                    MenuItem::action("Hide Strata", Hide),
                    MenuItem::separator(),
                    MenuItem::action("Quit Strata", Quit),
                ],
            },
            Menu {
                name: "File".into(),
                items: vec![
                    MenuItem::action("Scan Drives or Folders…", Choose),
                    MenuItem::action("Rescan", Rescan),
                ],
            },
            Menu {
                name: "Window".into(),
                items: vec![MenuItem::action("Minimize", Minimize)],
            },
        ]);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1040.), px(740.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(395.), px(402.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Strata".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(18.))),
                }),
                ..Default::default()
            },
            |w, cx| cx.new(|cx| Strata::new(paths, w, cx)),
        )
        .expect("Cannot open Strata");
        cx.activate(true);
    });
}

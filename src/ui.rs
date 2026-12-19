use super::*;
use art::readout;
const BG: u32 = 0x141517;
const SIDE: u32 = 0x1c1d20;
const LINE: u32 = 0x303136;
const TEXT: u32 = 0xf5f5f6;
const SUB: u32 = 0xb5b7bf;
const MUTED: u32 = 0x93959e;
const GOLD: u32 = 0xffb65a;
const GREEN: u32 = 0x71dfb4;
const SIDE_W: f32 = 212.;
pub const PAGES: [Page; 7] = [
    Page::Overview,
    Page::Browse,
    Page::Review,
    Page::Duplicates,
    Page::Large,
    Page::Worktrees,
    Page::Repos,
];

impl Kind {
    pub(super) fn style(self) -> (&'static str, u32, &'static str) {
        use Kind::*;
        match self {
            Builds => ("Builds", 0xff9b69, "hammer.fill"),
            Packages => ("Dependencies", 0x8cc6ff, "shippingbox.fill"),
            Git => (
                "Git history",
                0xef8077,
                "point.3.connected.trianglepath.dotted",
            ),
            Caches => ("Caches", 0x67cfce, "square.stack.3d.up.fill"),
            Apps => ("Applications", 0xbb9bfc, "app.fill"),
            Media => ("Media", 0xf09eb9, "photo.fill"),
            Archives => ("Archives", 0xc5d791, "doc.zipper"),
            Documents => ("Documents", 0xaab8d7, "doc.text.fill"),
            Disks => ("Disk images", 0x81a8e3, "externaldrive.fill"),
            Trash => ("Trash", 0xd07c72, "trash.fill"),
            Models => ("AI models", GOLD, "cube.transparent"),
            Databases => ("Databases", 0x859af1, "cylinder.fill"),
            Logs => ("Logs & records", GREEN, "text.alignleft"),
            Other => ("Other files", 0x8a909e, "doc.fill"),
        }
    }
}

impl Page {
    pub(super) fn title(self) -> (&'static str, &'static str) {
        match self {
            Self::Overview => ("Overview", "chart.bar.xaxis"),
            Self::Browse => ("Browse", "folder"),
            Self::Review => ("Cleanup", "sparkles"),
            Self::Worktrees => ("Worktrees", "arrow.triangle.branch"),
            Self::Repos => ("Repositories", "chevron.left.forwardslash.chevron.right"),
            Self::Duplicates => ("Duplicates", "square.on.square"),
            Self::Matches(_) => ("Matching files", "square.on.square"),
            Self::Large => ("Large files", "doc.text"),
            Self::Skipped => ("Skipped paths", "lock"),
            Self::Folder(_) => ("Folder", "folder"),
            Self::Category(k) => (k.style().0, k.style().2),
        }
    }
}

pub(super) fn bytes(n: u64) -> String {
    let mut val = n as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB", "PB"] {
        if val < 999.5 {
            break;
        }
        val /= 1000.;
        unit = next
    }
    let p = usize::from(val < 100. && unit != "B");
    format!("{val:.p$} {unit}")
}
pub(super) fn usage_note(index: &Index, used: u64) -> String {
    let mut note = format!("macOS reports {} used. ", bytes(used));
    if let Some(n) = index.system_and_data {
        note.push_str(&format!(
            "{} is outside the System and Data volumes. ",
            bytes(used - n)
        ));
    }
    let volumes = index.system_and_data.unwrap_or(used);
    let total = index.total();
    if volumes != total {
        let comparison = if volumes > total { "less" } else { "more" };
        note.push_str(&format!("Files account for {} {comparison} than the scanned volumes. Skipped paths, snapshots and shared blocks can affect the totals.", bytes(volumes.abs_diff(total))));
    }
    note
}

fn count(n: usize) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{},{:03}", count(n / 1000), n % 1000)
    }
}
pub(super) fn age(time: u32) -> String {
    if time == 0 {
        return "Unknown".into();
    }
    let secs = std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
        .saturating_sub(time as u64);
    match secs {
        0..60 => "Just now".into(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        86400..172800 => "Yesterday".into(),
        172800..2592000 => format!("{}d ago", secs / 86400),
        2592000..31536000 => format!("{}mo ago", secs / 2592000),
        _ => format!("{}y ago", secs / 31536000),
    }
}
fn label(s: impl IntoElement, pt: f32, c: u32) -> Div {
    div().text_size(px(pt)).text_color(rgb(c)).child(s)
}
fn row() -> Div {
    div().flex().items_center()
}
fn col() -> Div {
    div().flex().flex_col()
}
fn clip() -> Div {
    div().min_w_0().truncate()
}
fn dot(color: u32) -> Div {
    div()
        .flex_none()
        .size(px(8.))
        .bg(rgb(color))
        .rounded(px(2.))
}
fn drag() -> Div {
    div().h_full().on_mouse_down(MouseButton::Left, |e, w, _| {
        if e.click_count == 2 {
            w.zoom_window()
        } else {
            w.start_window_move()
        }
    })
}
fn button(id: impl Into<ElementId>) -> Stateful<Div> {
    row()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .rounded(px(6.))
        .h(px(30.))
        .px(px(8.))
        .gap(px(6.))
        .justify_center()
        .hover(|d| d.bg(rgba(0xffffff12)))
        .active(|d| d.bg(rgba(0xffffff22)))
}
struct Tip(SharedString);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .whitespace_normal()
            .px(px(10.))
            .py(px(7.))
            .max_w(px(415.))
            .rounded(px(6.))
            .shadow_lg()
            .border_1()
            .border_color(rgb(0x4a4b50))
            .bg(rgb(0x292a2f))
            .text_color(rgb(TEXT))
            .text_size(px(12.))
            .child(self.0.clone())
    }
}
fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let s = text.into();
    move |_, cx| cx.new(|_| Tip(s.clone())).into()
}

impl Strata {
    fn icon(&self, key: &'static str, s: f32, c: u32) -> Div {
        self.icons.get(key, s, c)
    }
    fn source(&self) -> String {
        if self.paths.len() > 1 {
            return format!("{} locations", self.paths.len());
        }
        let path = &self.paths[0];
        if path == Path::new("/") {
            "Startup disk".into()
        } else {
            display_path(path)
        }
    }
    fn live(&self) -> bool {
        self.job.is_some() && self.data.count() == 0
    }
    fn totals(&self) -> [u64; scan::KINDS.len()] {
        if self.live() {
            self.job
                .as_ref()
                .unwrap()
                .progress
                .totals
                .each_ref()
                .map(|n| n.load(Relaxed))
        } else {
            self.data.totals
        }
    }
    fn categories(&self) -> Vec<(Kind, u64)> {
        let mut items: Vec<_> = scan::KINDS
            .into_iter()
            .zip(self.totals())
            .filter(|&(_, n)| n > 0)
            .collect();
        items.sort_by_key(|&(k, n)| (k == Kind::Other, std::cmp::Reverse(n)));
        items
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let mut list = col()
            .id("nav-scroll")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .px(px(10.))
            .gap(px(2.));
        let live = self
            .job
            .as_ref()
            .filter(|_| self.live())
            .map(|j| j.progress.folders.lock().unwrap());
        for (i, p) in PAGES.into_iter().enumerate() {
            let active = p == self.view.page;
            let (name, icon) = p.title();
            let n = if let Some(live) = &live {
                match p {
                    Page::Review => live.cleanup.len(),
                    Page::Worktrees => live.worktrees.len(),
                    Page::Repos => live.repos.len(),
                    _ => 0,
                }
            } else {
                match p {
                    Page::Review => self.data.suggestions.len(),
                    Page::Worktrees => self.data.worktrees.len(),
                    Page::Repos => self.data.repos.len(),
                    Page::Duplicates => self.matches.groups.len(),
                    _ => 0,
                }
            };
            if i == 5 {
                list = list.child(
                    label("Development", 11.5, MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .ml(px(10.))
                        .mt(px(16.))
                        .mb(px(4.)),
                )
            }
            list = list.child(
                button(("nav", i))
                    .justify_start()
                    .h(px(32.))
                    .gap(px(10.))
                    .px(px(10.))
                    .when(active, |d| d.bg(rgb(0x323337)))
                    .text_color(rgb(if active { TEXT } else { SUB }))
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.icon(icon, 15., if active { GOLD } else { SUB }))
                    .child(name)
                    .child(div().flex_1())
                    .when(n > 0, |d| d.child(label(count(n), 11.5, MUTED)))
                    .on_click(cx.listener(move |s, _, _, cx| s.go(p, cx))),
            );
        }
        drop(live);
        if self.totals().iter().any(|n| *n > 0) {
            list = list.child(
                label("Categories", 11.5, MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .ml(px(10.))
                    .mt(px(16.))
                    .mb(px(4.)),
            );
            for (k, n) in self.categories() {
                let p = Page::Category(k);
                let (name, color, _) = k.style();
                list = list.child(
                    button(("category", k as usize))
                        .h(px(28.))
                        .justify_start()
                        .px(px(10.))
                        .gap(px(9.))
                        .when(p == self.view.page, |d| d.bg(rgb(0x333437)))
                        .child(dot(color))
                        .child(label(name, 12.5, SUB))
                        .child(div().flex_1())
                        .child(label(bytes(n), 11.5, MUTED))
                        .on_click(cx.listener(move |s, _, _, cx| s.go(p, cx))),
                );
            }
        }
        col()
            .flex_none()
            .w(px(SIDE_W))
            .h_full()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(drag().h(px(46.)).flex_none())
            .child(list.pb(px(14.)))
            .child(
                col()
                    .flex_none()
                    .p(px(10.))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        button("choose")
                            .justify_start()
                            .gap(px(9.))
                            .text_color(rgb(SUB))
                            .child(self.icon("folder.badge.plus", 16., SUB))
                            .child("Choose locations…")
                            .tooltip(tip("Select one or more disks or folders   ⌘O"))
                            .on_click(cx.listener(|s, _, _, cx| s.choose(cx))),
                    )
                    .when(self.paths != [PathBuf::from("/")], |d| {
                        d.child(
                            button("startup")
                                .justify_start()
                                .gap(px(9.))
                                .child(self.icon("internaldrive", 16., SUB))
                                .child("Scan startup disk")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.change_paths(vec![PathBuf::from("/")], cx)
                                })),
                        )
                    }),
            )
    }

    fn titlebar(&self, side: bool, width: f32, cx: &mut Context<Self>) -> Div {
        let small = width < 580.;
        let finish = self.scanning();
        let scanning = finish
            || self.job.is_some() && matches!(self.view.page, Page::Duplicates | Page::Matches(_));
        let source = self.source();
        row()
            .flex_none()
            .h(px(46.))
            .px(px(if small { 10. } else { 19. }))
            .gap(px(6.))
            .when(!side, |d| {
                d.child(drag().w(px(70.)).flex_none()).child(
                    button("menu")
                        .child(self.icon("sidebar.left", 16., SUB))
                        .tooltip(tip("Views and categories"))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.nav = !s.nav;
                            cx.notify()
                        })),
                )
            })
            .when(!self.history.is_empty(), |d| {
                d.child(
                    button("back")
                        .child(self.icon("chevron.left", 13., SUB))
                        .tooltip(tip("Back   ⌘["))
                        .on_click(cx.listener(|s, _, _, cx| s.back(cx))),
                )
            })
            .when(!small, |d| {
                d.child(
                    button("source")
                        .flex_shrink()
                        .min_w_0()
                        .max_w(px(width * 0.43))
                        .child(self.icon("internaldrive", 16., SUB))
                        .child(
                            clip()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(source.clone()),
                        )
                        .child(self.icon("chevron.down", 9., MUTED))
                        .tooltip(tip(format!("{source} · Choose disks or folders   ⌘O")))
                        .on_click(cx.listener(|s, _, _, cx| s.choose(cx))),
                )
            })
            .child(drag().flex_1().min_w(px(5.)))
            .child(
                button("filter")
                    .min_w_0()
                    .flex_shrink()
                    .w(px(if small { 96. } else { 146. }))
                    .justify_start()
                    .bg(rgb(0x202124))
                    .border_1()
                    .border_color(rgb(if self.searching { GOLD } else { LINE }))
                    .child(self.icon("magnifyingglass", 13., MUTED))
                    .child(
                        clip()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(rgb(if self.view.query.is_empty() {
                                MUTED
                            } else {
                                TEXT
                            }))
                            .when(
                                self.searching && self.replace && !self.view.query.is_empty(),
                                |d| d.bg(rgb(0x614b2b)),
                            )
                            .child(if self.view.query.is_empty() {
                                if self.searching {
                                    "│".into()
                                } else {
                                    "Filter".into()
                                }
                            } else {
                                self.view.query.clone()
                            }),
                    )
                    .when(
                        !small && !self.searching && self.view.query.is_empty(),
                        |d| d.child(label("⌘F", 11.5, MUTED)),
                    )
                    .when(self.searching || !self.view.query.is_empty(), |d| {
                        d.child(
                            row()
                                .id("clear")
                                .child(self.icon("xmark.circle.fill", 13., MUTED))
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.view.query.clear();
                                    s.searching = false;
                                    s.replace = false;
                                    s.reorder(cx);
                                    cx.stop_propagation()
                                })),
                        )
                    })
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.searching = true;
                        s.replace = true;
                        cx.notify()
                    })),
            )
            .child(
                button("commands")
                    .child(self.icon("command", 14., TEXT))
                    .when(width >= 680., |d| d.child(label("Commands", 12., TEXT)))
                    .when((475. ..680.).contains(&width), |d| {
                        d.child(label("K", 12., SUB))
                    })
                    .tooltip(tip("Commands   ⌘K"))
                    .on_click(cx.listener(|s, _, w, cx| s.execute(&Command::Palette, w, cx))),
            )
            .child(
                button("rescan")
                    .tooltip(tip(if finish {
                        "Use results so far   ⌘."
                    } else if scanning {
                        "Stop and keep verified matches   ⌘."
                    } else {
                        "Rescan   ⌘R"
                    }))
                    .child(self.icon(
                        if scanning {
                            "stop.circle"
                        } else {
                            "arrow.clockwise"
                        },
                        15.,
                        if scanning { GOLD } else { SUB },
                    ))
                    .when(!small, |d| {
                        d.child(label(
                            if finish {
                                "Use results"
                            } else if scanning {
                                "Stop"
                            } else {
                                "Rescan"
                            },
                            12.5,
                            SUB,
                        ))
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if scanning {
                            s.execute(&Command::Finish, w, cx)
                        } else {
                            s.rescan(cx)
                        }
                    })),
            )
    }
    fn chart(&self, width: f32, show_key: bool, cx: &mut Context<Self>) -> Div {
        let items = self.categories();
        let total: u64 = items.iter().map(|(_, n)| n).sum();
        let small = width < 590.;
        let capacity = self.data.capacity;
        let used = self.data.startup_used();
        let mut graph = row()
            .h(px(if small { 15. } else { 20. }))
            .gap(px(2.))
            .overflow_hidden();
        let mut key = row().gap(px(10.));
        for (i, &(k, n)) in items.iter().enumerate() {
            let (name, color, _) = k.style();
            let ratio = n as f32 / total as f32;
            if ratio > 0.004 {
                graph = graph.child(
                    div()
                        .id(("segment", i))
                        .h_full()
                        .w(relative(ratio))
                        .min_w_0()
                        .cursor_pointer()
                        .opacity(if matches!(self.view.page,Page::Category(j) if j!=k) {
                            0.35
                        } else {
                            0.96
                        })
                        .hover(|d| d.opacity(1.))
                        .child(art::spectrum(color, true))
                        .tooltip(tip(format!(
                            "{name}   {}   ·   {:.1}%",
                            bytes(n),
                            ratio * 100.
                        )))
                        .on_click(cx.listener(move |s, _, _, cx| s.go(Page::Category(k), cx))),
                );
            }
            if show_key
                && i < (if small {
                    2
                } else if width < 805. {
                    3
                } else {
                    4
                })
            {
                key = key.child(
                    button(("key", i))
                        .px(px(3.))
                        .h(px(23.))
                        .child(dot(color))
                        .child(label(name, 12., SUB))
                        .child(label(bytes(n), 12., TEXT).font_weight(FontWeight::MEDIUM))
                        .on_click(cx.listener(move |s, _, _, cx| s.go(Page::Category(k), cx))),
                );
            }
        }
        if items.is_empty() {
            graph = graph.child(art::spectrum(MUTED, false))
        }
        let size = bytes(total);
        col()
            .flex_none()
            .px(px(if small { 12. } else { 18. }))
            .pt(px(3.))
            .pb(px(if show_key { 6. } else { 10. }))
            .gap(px(8.))
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        label(size.clone(), if small { 21. } else { 24. }, TEXT)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        label(
                            if self.live() || self.data.stalled > 0 {
                                "found"
                            } else {
                                "in files"
                            },
                            13.,
                            SUB,
                        )
                        .pt(px(6.)),
                    )
                    .child(div().flex_1())
                    .when_some(capacity, |d, (cap, free)| {
                        if let Some(used) = used {
                            let mut summary = format!("{} free", bytes(free));
                            if !small {
                                summary.push_str(&format!(
                                    "   ·   {} difference",
                                    bytes(used.abs_diff(total))
                                ));
                            }
                            let color = if self.view.show_usage { GOLD } else { SUB };
                            return d.child(
                                button("usage")
                                    .px(px(4.))
                                    .child(label(summary, 12., SUB))
                                    .child(self.icon("info.circle", 14., color))
                                    .tooltip(tip("Compare the scan with macOS disk usage"))
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.view.show_usage = !s.view.show_usage;
                                        cx.notify()
                                    })),
                            );
                        }
                        d.child(label(
                            if small {
                                format!("{} free", bytes(free))
                            } else {
                                format!("{} free of {}", bytes(free), bytes(cap))
                            },
                            12.5,
                            SUB,
                        ))
                    })
                    .when(
                        !self.data.suggestions.is_empty() && (!small || capacity.is_none()),
                        |d| {
                            d.child(
                                button("review")
                                    .ml(px(6.))
                                    .bg(rgb(0x352b21))
                                    .child(self.icon("sparkles", 13., GOLD))
                                    .child(
                                        label("Review cleanup", 12., GOLD)
                                            .font_weight(FontWeight::MEDIUM),
                                    )
                                    .on_click(cx.listener(|s, _, _, cx| s.go(Page::Review, cx))),
                            )
                        },
                    )
                    .child(readout(Some(format!(
                        "{size} indexed. Sizes include shared blocks."
                    )))),
            )
            .child(graph)
            .when(show_key && !self.view.show_usage, |d| d.child(key))
            .when_some(used.filter(|_| self.view.show_usage), |d, used| {
                let note = usage_note(&self.data, used);
                d.child(
                    row()
                        .gap(px(9.))
                        .p(px(9.))
                        .rounded(px(6.))
                        .bg(rgb(SIDE))
                        .child(
                            label(note.clone(), 12., SUB)
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .line_height(px(16.)),
                        )
                        .child(
                            button("collapse")
                                .p_0()
                                .w(px(18.))
                                .child(self.icon("xmark", 11., MUTED))
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.view.show_usage = false;
                                    cx.notify()
                                })),
                        )
                        .child(readout(Some(note))),
                )
            })
    }

    fn tabs(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let mut tabs = row()
            .flex_none()
            .px(px(if width < 550. { 9. } else { 16. }))
            .gap(px(4.))
            .h(px(31.))
            .mb(px(7.));
        for (i, page) in PAGES.into_iter().enumerate() {
            if width < 540. && matches!(page, Page::Browse | Page::Large | Page::Repos) {
                continue;
            }
            let active = page == self.view.page
                || matches!(
                    (page, self.view.page),
                    (Page::Duplicates, Page::Matches(_)) | (Page::Browse, Page::Folder(_))
                );
            let (name, icon) = page.title();
            let color = if active { GOLD } else { SUB };
            let title = if page == Page::Repos { "Repos" } else { name };
            tabs = tabs.child(
                button(("tab", i))
                    .h(px(27.))
                    .px(px(7.))
                    .gap(px(5.))
                    .when(active, |d| d.bg(rgb(0x382f24)))
                    .when(width >= 670. || (425. ..540.).contains(&width), |d| {
                        d.child(self.icon(icon, 13., color))
                    })
                    .child(label(title, 12., color).font_weight(FontWeight::MEDIUM))
                    .tooltip(tip(format!("{name}   ⌘{}", i + 1)))
                    .on_click(cx.listener(move |s, _, _, cx| s.go(page, cx))),
            );
        }
        tabs
    }

    fn filters(&self, cx: &mut Context<Self>) -> Div {
        let mut filters = row().flex_none().gap(px(4.));
        for (i, (text, min, days)) in [
            ("100 MB+", 100_000_000, 0),
            ("1 GB+", 1_000_000_000, 0),
            ("30d idle", 0, 30),
            ("90d idle", 0, 90),
        ]
        .into_iter()
        .enumerate()
        {
            let active = if days > 0 {
                self.view.idle_days == days
            } else {
                self.view.min_bytes == min
            };
            if i == 2 {
                filters = filters.child(div().w(px(1.)).h(px(14.)).mx(px(3.)).bg(rgb(LINE)))
            }
            let tip_text = if days > 0 {
                format!(
                    "Last access or modification more than {days} days ago. Unknown dates are excluded."
                )
            } else {
                format!("At least {} allocated on disk", bytes(min))
            };
            filters = filters.child(
                button(("filter-size-age", i))
                    .h(px(24.))
                    .px(px(7.))
                    .bg(rgb(if active { 0x443423 } else { 0x242529 }))
                    .child(label(text, 11.5, if active { GOLD } else { SUB }))
                    .tooltip(tip(tip_text))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if days > 0 {
                            s.view.idle_days = if active { 0 } else { days }
                        } else {
                            s.view.min_bytes = if active { 0 } else { min }
                        }
                        s.searching = false;
                        s.reorder(cx)
                    })),
            );
        }
        filters
    }

    fn generated_button(&self, small: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        button("generated")
            .h(px(27.))
            .bg(rgb(0x382f24))
            .child(self.icon("hammer", 14., GOLD))
            .when(!small, |d| d.child(label("Review generated", 12., GOLD)))
            .tooltip(tip("Review generated files in these projects   ⇧⌘G"))
            .on_click(cx.listener(|s, _, w, cx| s.execute(&Command::Generated, w, cx)))
    }

    fn heading(&self, small: bool, cx: &mut Context<Self>) -> Div {
        let page = self.view.page;
        let mut name = page.title().0.to_string();
        let detail: String;
        match page {
            Page::Overview => return div(),
            Page::Folder(i) => {
                let path = self.data.path(i);
                name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                detail = format!(
                    "{}   ·   {}",
                    bytes(self.data[i].bytes),
                    display_path(&path)
                );
            }
            Page::Browse => detail = self.source(),
            Page::Review => {
                let total: u64 = self.rows.iter().map(|&i| self.data[i].bytes).sum();
                if self.view.projects.is_empty() {
                    detail = format!(
                        "{} to review. Shared files may free less space.",
                        bytes(total)
                    );
                } else {
                    name = "Generated files".into();
                    let scope = if self.view.projects.len() == 1 {
                        display_path(&self.data.path(self.view.projects[0]))
                    } else {
                        format!("{} projects", count(self.view.projects.len()))
                    };
                    detail = format!("{} to review   ·   {scope}", bytes(total));
                }
            }
            Page::Worktrees => {
                let total: u64 = self.rows.iter().map(|&i| self.data[i].bytes).sum();
                detail = format!(
                    "{} in linked checkouts. Check for uncommitted work first.",
                    bytes(total)
                )
            }
            Page::Repos => detail = "Select projects to review just their generated files.".into(),
            Page::Large => detail = "Files using at least 10 MB on disk.".into(),
            Page::Duplicates => {
                detail = if self.matches.min == 0 {
                    "Choose a minimum size to compare file contents with SHA-256.".into()
                } else {
                    let status = if self.job.as_ref().is_some_and(|j| j.hash) {
                        "Checking…".into()
                    } else if self.matches.partial {
                        "Partial check".into()
                    } else {
                        format!("{} skipped", count(self.matches.failed as usize))
                    };
                    let extra =
                        if self.view.min_bytes > self.matches.min || !self.view.query.is_empty() {
                            self.rows.iter().fold(0u64, |sum, &i| {
                                sum.saturating_add(
                                    self.data[i]
                                        .size
                                        .saturating_mul(self.matches.groups[&i].len() as u64 - 1),
                                )
                            })
                        } else {
                            self.matches.extra
                        };
                    format!(
                        "{} in extra copies   ·   SHA-256 verified   ·   {status}",
                        bytes(extra)
                    )
                };
            }
            Page::Matches(_) => {
                detail = "Check the locations and metadata before removing a copy.".into()
            }
            Page::Skipped => {
                detail = format!(
                    "{} {}   ·   {} inaccessible   ·   {} unreadable entries",
                    count(self.data.stalled),
                    if self.data.stopped {
                        "unfinished"
                    } else {
                        "stalled"
                    },
                    count(self.data.errors.len() - self.data.stalled),
                    count(self.data.missed as usize)
                )
            }
            Page::Category(k) => {
                detail = format!("{} on disk", bytes(self.data.totals[k as usize]))
            }
        }
        let filters = matches!(
            page,
            Page::Review | Page::Worktrees | Page::Repos | Page::Large | Page::Category(_)
        );
        let title = row().gap(px(8.))
            .child(clip().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child(name.clone()))
            .child(label(count(self.rows.len()),12.,MUTED).flex_none())
            .child(div().flex_1())
            .when(filters && !small,|d|d.child(self.filters(cx)))
            .when(matches!(page,Page::Folder(_)) && self.selection.count==0 && self.can_review(), |d| d.child(self.generated_button(small,cx)))
            .when(matches!(page,Page::Matches(_)), |d| d.child(button("keep")
                .child(label("Select all but newest",12.,GOLD))
                .on_click(cx.listener(|s,_,w,cx|s.execute(&Command::KeepNewest,w,cx)))))
            .when(page == Page::Skipped, |d| d.child(button("privacy")
                .child(label("Privacy settings",12.,GOLD))
                .on_click(|_,_,cx| cx.open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"))))
            .child(readout(Some(format!("{name}. {detail}"))));
        let mut h = col()
            .flex_none()
            .mx(px(if small { 12. } else { 18. }))
            .gap(px(5.))
            .pb(px(8.))
            .child(title)
            .child(
                label(detail, 12.5, SUB)
                    .whitespace_normal()
                    .line_height(px(17.))
                    .line_clamp(2)
                    .text_ellipsis(),
            );
        if filters && small {
            h = h.child(self.filters(cx))
        }
        if page == Page::Duplicates
            && let Some(job) = self.job.as_ref().filter(|j| j.hash)
        {
            let total = job.progress.candidates.load(Relaxed).max(1);
            let ratio = (job.progress.count.load(Relaxed) as f32 / total as f32).min(1.);
            h = h.child(
                div()
                    .h(px(3.))
                    .w_full()
                    .bg(rgb(LINE))
                    .rounded(px(2.))
                    .child(
                        div()
                            .h_full()
                            .w(relative(ratio))
                            .bg(rgb(GOLD))
                            .rounded(px(2.)),
                    ),
            );
        }
        if page == Page::Duplicates && !self.scanning() && self.data.files > 0 {
            let mut controls = row().gap(px(5.));
            let visible = self.view.min_bytes.max(self.matches.min);
            for (min, title) in [(AUTO_MIN, "10 MB+"), (1_000_000, "1 MB+"), (1, "All sizes")] {
                let active = visible == min;
                controls = controls.child(
                    button(("hash", min as usize))
                        .h(px(26.))
                        .bg(rgb(if active { 0x493723 } else { LINE }))
                        .child(label(title, 12., if active { GOLD } else { TEXT }))
                        .tooltip(tip(
                            "Show matches of this size. Only unchecked sizes need more work.",
                        ))
                        .on_click(cx.listener(move |s, _, _, cx| s.check_size(min, cx))),
                );
            }
            let color = if self.auto_check { GOLD } else { SUB };
            controls = controls
                .child(div().flex_1())
                .child(
                    button("auto-check")
                        .h(px(26.))
                        .child(self.icon(
                            if self.auto_check {
                                "checkmark.square.fill"
                            } else {
                                "square"
                            },
                            14.,
                            color,
                        ))
                        .child(label(
                            if small { "Auto" } else { "Auto 10 MB+" },
                            12.,
                            color,
                        ))
                        .tooltip(tip(
                            "Check files of 10 MB or larger in the background after each scan",
                        ))
                        .on_click(cx.listener(|s, _, w, cx| s.execute(&Command::AutoCheck, w, cx))),
                )
                .when(self.job.is_none(), |d| {
                    d.child(
                        button("verify")
                            .h(px(26.))
                            .child(self.icon("arrow.clockwise", 13., SUB))
                            .when(!small, |d| {
                                d.child(label(
                                    if self.matches.partial {
                                        "Resume"
                                    } else {
                                        "Recheck"
                                    },
                                    12.,
                                    SUB,
                                ))
                            })
                            .tooltip(tip(
                                "Recheck files from this scan, reusing unchanged hashes   ⇧⌘D",
                            ))
                            .on_click(
                                cx.listener(|s, _, w, cx| s.execute(&Command::Recheck, w, cx)),
                            ),
                    )
                });
            h = h.child(controls);
        }
        h
    }

    fn check(&self, checked: bool, partial: bool) -> Div {
        self.icon(
            if partial {
                "minus.square.fill"
            } else if checked {
                "checkmark.square.fill"
            } else {
                "square"
            },
            16.,
            if partial || checked { GOLD } else { MUTED },
        )
    }

    fn columns(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let overview = self.view.page == Page::Overview;
        let mut r = row()
            .h(px(if overview { 32. } else { 27. }))
            .flex_none()
            .px(px(if width < 590. { 12. } else { 18. }))
            .border_b_1()
            .border_color(rgb(LINE));
        if self.selectable() {
            let all = self.selection.count == self.rows.len();
            r = r.child(
                button("select-all")
                    .p_0()
                    .w(px(18.))
                    .h(px(25.))
                    .mr(px(8.))
                    .child(self.check(all, !all && self.selection.count > 0))
                    .tooltip(tip(if all {
                        "Deselect all   ⇧⌘A"
                    } else {
                        "Select all   ⌘A"
                    }))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.searching = false;
                        s.execute(
                            if all {
                                &Command::NoneSelected
                            } else {
                                &Command::All
                            },
                            w,
                            cx,
                        )
                    })),
            );
        }
        for (sort, name, w) in [
            (Sort::Name, if overview { "Locations" } else { "Name" }, 0.),
            (Sort::Last, "Last used", 88.),
            (
                Sort::Size,
                if self.view.page == Page::Duplicates {
                    "Size each"
                } else {
                    "Size"
                },
                96.,
            ),
        ] {
            if sort == Sort::Last && width < 535. {
                continue;
            }
            let active = self.view.sort == sort;
            let asc = self.view.reverse == (sort == Sort::Size);
            let help = match sort {
                Sort::Last => {
                    "Most recent access or modification, including contents. Access times may be approximate."
                }
                Sort::Size => {
                    "Allocated space includes shared blocks. Duplicate groups show the size of one file."
                }
                Sort::Name => "Sort by name",
            };
            let header = row()
                .id(("sort", sort as usize))
                .h_full()
                .gap(px(5.))
                .cursor_pointer()
                .when(w == 0., |d| d.flex_1())
                .when(w > 0., |d| d.flex_none().w(px(w)).justify_end())
                .text_size(px(12.))
                .text_color(rgb(if active { TEXT } else { MUTED }))
                .hover(|d| d.text_color(rgb(TEXT)))
                .when(sort == Sort::Name && overview, |d| {
                    d.text_size(px(15.))
                        .text_color(rgb(TEXT))
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .child(name)
                .when(active, |d| {
                    d.child(self.icon(if asc { "chevron.up" } else { "chevron.down" }, 9., SUB))
                })
                .tooltip(tip(help))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.view.reverse = s.view.sort == sort && !s.view.reverse;
                    s.view.sort = sort;
                    s.reorder(cx)
                }));
            r = r.child(header)
        }
        r.child(div().flex_none().w(px(32.)))
    }

    // The first flex measurement in a virtual row can be zero. Fit to the final column width.
    fn fitted(
        &self,
        text: impl Into<SharedString>,
        width: f32,
        size: f32,
        color: u32,
        cx: &App,
    ) -> Div {
        let mut wrapper = cx.text_system().line_wrapper(self.font.clone(), px(size));
        let text = wrapper.truncate_line(text.into(), px(width - 4.), "…", &mut vec![]);
        label(text, size, color)
            .w(px(width))
            .whitespace_nowrap()
            .overflow_hidden()
    }
    fn item(&self, pos: usize, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = self.rows[pos];
        let page = self.view.page;
        let path = self.path(id);
        let full = display_path(&path);
        let mut name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "System volume".into());
        if path == Path::new(scan::DATA) {
            name = "Data volume".into()
        }
        let mut note = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(display_path)
            .unwrap_or_else(|| full.clone());
        let mut size = String::new();
        let mut last = String::new();
        let mut reason = None;
        let mut share = 0.;
        let (mut symbol, mut color) = ("lock.fill", GOLD);
        let skipped = page == Page::Skipped;
        let mut open = false;
        if skipped {
            note = format!("{}   ·   {}", self.data.errors[id as usize].1, full);
        } else {
            let n = &self.data[id];
            let k = n.kind;
            let (cat, tint, icon) = k.style();
            color = tint;
            symbol = icon;
            open = n.dir() || page == Page::Duplicates;
            if n.dir() && k == Kind::Other {
                symbol = "folder.fill";
                color = 0x85bafa
            }
            let project = self.data.projects.get(&id);
            if project.is_some_and(|p| p.worktree) {
                symbol = Page::Worktrees.title().1;
                color = GREEN;
                let repo = path
                    .parent()
                    .and_then(|p| p.file_name())
                    .unwrap_or_default()
                    .to_string_lossy();
                // Keep long generated suffixes out of the title. Hover and Copy Path retain the full name.
                if let Some((base, suffix)) = name.rsplit_once('-')
                    && suffix.len() >= 16
                    && suffix.bytes().all(|c| c.is_ascii_hexdigit())
                {
                    name = format!("{base}-{}…", &suffix[..4]);
                }
                name = format!("{repo}   /   {name}");
            } else if project.is_some() {
                symbol = Page::Repos.title().1;
                color = 0xc1a4ff;
            } else if n.dir()
                && self.data.suggestions.contains_key(&id)
                && let Some(parent) = path.parent().and_then(|p| p.file_name())
            {
                name = format!("{}   /   {name}", parent.to_string_lossy());
            }
            if matches!(page, Page::Worktrees | Page::Repos | Page::Overview)
                && let Some(project) = project
            {
                let parts = project
                    .usage
                    .iter()
                    .map(|(k, n)| format!("{} {}", k.style().0, bytes(*n)))
                    .collect::<Vec<_>>();
                if !parts.is_empty() {
                    note = parts.join("   ·   ");
                }
            }
            if let Some(&shared) = self.data.shared.get(&id)
                && shared >= 100_000_000
            {
                note = format!("{}+ shared   ·   {note}", bytes(shared));
            }
            if page == Page::Review {
                reason = self.data.suggestions.get(&id).copied()
            }
            if page == Page::Duplicates {
                let group = &self.matches.groups[&id];
                let shared = group
                    .iter()
                    .filter(|i| self.data.exclusive.get(i) == Some(&0))
                    .count();
                note = format!(
                    "{} copies   ·   {}",
                    group.len(),
                    if shared == group.len() {
                        "No exclusive blocks".into()
                    } else if shared > 0 {
                        format!("{shared} with no exclusive blocks")
                    } else {
                        "Compare locations".into()
                    }
                );
                size = bytes(n.size);
            } else {
                size = bytes(n.bytes);
                if n.ty == scan::Type::Shared {
                    note = "Hard link · counted at another location".into()
                } else if n.ty == scan::Type::Offline {
                    note = "Cloud only · skipped".into()
                } else if let Some(&private) = self.data.exclusive.get(&id)
                    && private < n.bytes
                {
                    note = format!("{} exclusive   ·   {note}", bytes(private));
                } else if matches!(page, Page::Folder(_)) && !self.data.shared.contains_key(&id) {
                    note = if n.dir() {
                        format!(
                            "{} {}   ·   {}",
                            count(n.children.len()),
                            if n.children.len() == 1 {
                                "item"
                            } else {
                                "items"
                            },
                            if k == Kind::Other { "Folder" } else { cat }
                        )
                    } else {
                        cat.into()
                    };
                }
            }
            last = age(n.last);
            let max = self.rows.first().map(|&i| self.data[i].bytes).unwrap_or(0);
            if self.view.sort == Sort::Size
                && !self.view.reverse
                && page != Page::Duplicates
                && max > 0
            {
                share = (n.bytes as f32 / max as f32).min(1.)
            }
        }
        let available = width - if width < 590. { 24. } else { 36. };
        let label_width = available
            - 26.
            - 32.
            - if self.selectable() { 26. } else { 0. }
            - if skipped {
                0.
            } else if width < 535. {
                96.
            } else {
                192.
            };
        let h = if page == Page::Review { 58. } else { 43. };
        let selected = self.selection.has(pos) || self.view.selected == Some(pos);
        let a11y = format!(
            "{name}. {note}. {size}. {last}. {}. {full}",
            reason.unwrap_or("")
        );
        let tooltip = if let Some(reason) = reason {
            format!("{full}\n{reason}")
        } else {
            if width < 535. && !last.is_empty() {
                format!("{full} · {last}")
            } else {
                full.clone()
            }
        };
        row()
            .relative()
            .id(("row", pos))
            .h(px(h))
            .w_full()
            .px(px(if width < 590. { 12. } else { 18. }))
            .border_b_1()
            .border_color(rgb(0x202124))
            .when(selected, |d| d.bg(rgb(0x303338)))
            .when(!selected, |d| d.hover(|d| d.bg(rgb(0x202125))))
            .gap(px(8.))
            .when(self.selectable(), |d| {
                d.child(
                    button(("check", pos))
                        .p_0()
                        .w(px(18.))
                        .h(px(30.))
                        .child(self.check(self.selection.has(pos), false))
                        .tooltip(tip(if self.selection.has(pos) {
                            "Deselect item"
                        } else {
                            "Select item"
                        }))
                        .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            s.select(pos, true, e.modifiers().shift);
                            cx.notify()
                        })),
                )
            })
            .child(self.icon(symbol, 18., color))
            .child(
                col()
                    .flex_none()
                    .w(px(label_width))
                    .gap(px(1.))
                    .child(
                        self.fitted(name, label_width, 13., TEXT, cx)
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .child(self.fitted(note, label_width, 11.5, MUTED, cx))
                    .when_some(reason, |d, t| {
                        d.child(self.fitted(t, label_width, 11.5, 0xecc28e, cx))
                    }),
            )
            .when(!skipped, |d| {
                d.when(width >= 535., |d| {
                    d.child(label(last, 12., SUB).text_right().w(px(88.)).flex_none())
                })
                .child(
                    col()
                        .flex_none()
                        .w(px(88.))
                        .items_end()
                        .gap(px(4.))
                        .child(label(size, 13., TEXT).font_weight(FontWeight::MEDIUM))
                        .when(share > 0., |d| {
                            d.child(
                                div()
                                    .w(px(77.))
                                    .h(px(3.))
                                    .rounded(px(1.))
                                    .bg(rgb(LINE))
                                    .child(
                                        div()
                                            .w(relative(share))
                                            .min_w(px(1.))
                                            .h_full()
                                            .bg(rgb(color))
                                            .rounded(px(1.)),
                                    ),
                            )
                        }),
                )
            })
            .child(
                button(("more", pos))
                    .p_0()
                    .w(px(24.))
                    .child(self.icon("ellipsis", 15., SUB))
                    .tooltip(tip("Actions"))
                    .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        s.show_menu(pos, e.position(), cx)
                    })),
            )
            .child(readout(Some(if selected {
                format!("Selected. {a11y}")
            } else {
                a11y
            })))
            .tooltip(tip(tooltip))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| s.show_menu(pos, e.position, cx)),
            )
            .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                let mods = e.modifiers();
                if mods.control {
                    return s.show_menu(pos, e.position(), cx);
                }
                s.select(pos, mods.platform, mods.shift);
                if !mods.platform
                    && !mods.shift
                    && (e.click_count() == 2 || page == Page::Duplicates && open)
                {
                    s.enter(id, cx)
                }
                cx.notify()
            }))
    }

    fn context_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (at, target) = self.menu.as_ref()?;
        let mut panel = col()
            .occlude()
            .w(px(204.))
            .p(px(5.))
            .rounded(px(8.))
            .shadow_lg()
            .bg(rgb(0x292a2e))
            .border_1()
            .border_color(rgb(0x44454a))
            .on_mouse_down_out(cx.listener(|s, e: &MouseDownEvent, _, cx| {
                s.menu = None;
                if e.button != MouseButton::Right {
                    cx.stop_propagation()
                }
                cx.notify()
            }));
        let group = self.view.page == Page::Duplicates;
        let mut items = vec![Command::Reveal, Command::Copy];
        match target {
            Target::Live(_) => items.push(Command::Finish),
            Target::Item(id) => {
                if group || self.view.page != Page::Skipped && self.data[*id].dir() {
                    items.insert(0, Command::Open);
                    if !group {
                        items.push(Command::Focus)
                    }
                }
                if self.can_review() {
                    items.push(Command::Generated)
                }
                if self.selectable() {
                    items.push(Command::All);
                }
                if self.selection.count > 0 && !self.scanning() {
                    items.push(Command::Trash)
                }
            }
        }
        for (i, cmd) in items.into_iter().enumerate() {
            let (name, icon, _) = cmd.info();
            let color = if cmd == Command::Trash {
                0xff958d
            } else {
                TEXT
            };
            let title = match cmd {
                Command::Open if group => "Compare copies".into(),
                Command::Open => "Explore folder".into(),
                Command::Copy if self.selection.count < 2 => "Copy path".into(),
                Command::Trash if self.selection.count > 1 => {
                    format!("Trash {} items…", count(self.selection.count))
                }
                _ => name.to_string(),
            };
            if cmd == Command::Trash {
                panel = panel.child(div().my(px(3.)).h(px(1.)).bg(rgb(0x44454a)))
            }
            panel = panel.child(
                button(("action", i))
                    .justify_start()
                    .gap(px(9.))
                    .h(px(27.))
                    .child(self.icon(icon, 14., color))
                    .child(label(title, 12.5, color))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        if let Some((_, Target::Live(p))) = s.menu.take() {
                            match cmd {
                                Command::Reveal => cx.reveal_path(&p),
                                Command::Copy => cx.write_to_clipboard(ClipboardItem::new_string(
                                    p.to_string_lossy().into_owned(),
                                )),
                                _ => s.execute(&cmd, w, cx),
                            }
                            cx.notify()
                        } else {
                            s.execute(&cmd, w, cx)
                        }
                    })),
            );
        }
        Some(
            anchored()
                .position(*at)
                .snap_to_window_with_margin(px(6.))
                .child(panel),
        )
    }

    fn loading(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let small = width < 590.;
        let job = self.job.as_ref().unwrap();
        let folders = job.progress.folders.lock().unwrap();
        let (heading, icon, mut rows) = match self.view.page {
            Page::Review => ("Cleanup so far", "sparkles", folders.cleanup.clone()),
            Page::Worktrees => (
                "Worktrees so far",
                "arrow.triangle.branch",
                folders.worktrees.clone(),
            ),
            Page::Repos => (
                "Repositories so far",
                "chevron.left.forwardslash.chevron.right",
                folders.repos.clone(),
            ),
            _ => (
                "Largest locations so far",
                "chart.bar.fill",
                folders.largest(&job.progress.leaders.lock().unwrap()),
            ),
        };
        drop(folders);
        if !self.view.query.is_empty() {
            let query = self.view.query.to_lowercase();
            rows = rows
                .iter()
                .filter(|(_, path)| display_path(path).to_lowercase().contains(&query))
                .cloned()
                .collect();
        }
        let d = col()
            .flex_1()
            .overflow_hidden()
            .px(px(if small { 12. } else { 18. }))
            .gap(px(8.))
            .child(label(heading, 15., TEXT).font_weight(FontWeight::SEMIBOLD))
            .child(readout(Some(heading.into())));
        if rows.is_empty() {
            return d.child(label(
                if self.view.query.is_empty() {
                    "Reading directories…"
                } else {
                    "No matches yet"
                },
                12.5,
                MUTED,
            ));
        }
        let label_width = width - if small { 24. } else { 36. } - 36. - 80. - 34.;
        d.child(
            uniform_list(
                "live-items",
                rows.len(),
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|i| {
                            let (n, path) = &rows[i];
                            let p = path.clone();
                            let menu_path = p.clone();
                            let button_path = p.clone();
                            row()
                                .id(("live", i))
                                .flex_none()
                                .h(px(46.))
                                .gap(px(10.))
                                .border_b_1()
                                .border_color(rgb(LINE))
                                .child(s.icon(icon, 16., MUTED))
                                .child(
                                    col()
                                        .flex_none()
                                        .w(px(label_width))
                                        .child(
                                            s.fitted(
                                                path.file_name()
                                                    .unwrap_or_default()
                                                    .to_string_lossy()
                                                    .into_owned(),
                                                label_width,
                                                13.,
                                                TEXT,
                                                cx,
                                            ),
                                        )
                                        .child(s.fitted(
                                            display_path(path),
                                            label_width,
                                            11.5,
                                            MUTED,
                                            cx,
                                        )),
                                )
                                .child(div().text_right().w(px(80.)).child(bytes(*n)))
                                .child(
                                    button(("live-more", i))
                                        .p_0()
                                        .w(px(24.))
                                        .child(s.icon("ellipsis", 15., SUB))
                                        .tooltip(tip("Actions"))
                                        .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                                            cx.stop_propagation();
                                            s.menu = Some((
                                                e.position(),
                                                Target::Live(button_path.clone()),
                                            ));
                                            cx.notify()
                                        })),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                                        s.menu =
                                            Some((e.position, Target::Live(menu_path.clone())));
                                        cx.notify()
                                    }),
                                )
                                .child(readout(Some(format!(
                                    "{}. {}",
                                    display_path(path),
                                    bytes(*n)
                                ))))
                                .tooltip(tip(display_path(path)))
                                .on_click(cx.listener(move |_, e: &ClickEvent, _, cx| {
                                    if e.click_count() == 2 {
                                        cx.reveal_path(&p)
                                    }
                                }))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .min_h_0()
            .flex_1(),
        )
    }

    fn palette_panel(&self, width: f32, height: f32, cx: &mut Context<Self>) -> Option<Div> {
        let state = self.palette.as_ref()?;
        let commands = self.commands();
        let cursor = state.cursor.min(commands.len().saturating_sub(1));
        let query = state.query.clone();
        let h = ((height - 126.) / 32.).floor().clamp(3., 10.);
        let mut panel = col()
            .occlude()
            .w(px((width - 32.).min(428.)))
            .p(px(6.))
            .rounded(px(11.))
            .shadow_lg()
            .bg(rgb(0x222327))
            .border_1()
            .border_color(rgb(0x48494f))
            .on_mouse_down_out(cx.listener(|s, _, _, cx| {
                cx.stop_propagation();
                s.palette = None;
                cx.notify()
            }))
            .child(
                row()
                    .px(px(11.))
                    .h(px(40.))
                    .gap(px(10.))
                    .mb(px(4.))
                    .border_b_1()
                    .border_color(rgb(0x3b3d42))
                    .child(self.icon("command", 16., GOLD))
                    .child(
                        clip()
                            .flex_1()
                            .text_size(px(14.))
                            .text_color(rgb(if query.is_empty() { MUTED } else { TEXT }))
                            .child(if query.is_empty() {
                                "Search commands…".to_string()
                            } else {
                                format!("{query}│")
                            }),
                    )
                    .child(
                        button("close-commands")
                            .h(px(23.))
                            .child(label("Esc", 11., SUB))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.palette = None;
                                cx.notify()
                            })),
                    ),
            );
        if commands.is_empty() {
            panel = panel.child(label("No matching commands", 13., SUB).p(px(14.)))
        } else {
            let rows = commands.len();
            let list = uniform_list(
                "commands-list",
                rows,
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|i| {
                            let cmd = commands[i];
                            let (title, icon, keys) = cmd.info();
                            let shortcut = keys
                                .replace("cmd-shift-", "⇧⌘")
                                .replace("cmd-", "⌘")
                                .replace("backspace", "⌫")
                                .replace("down", "↓")
                                .to_uppercase();
                            let tint = if cmd == Command::Trash {
                                0xff958d
                            } else if i == cursor {
                                GOLD
                            } else {
                                SUB
                            };
                            button(("command", i))
                                .w_full()
                                .h(px(32.))
                                .gap(px(10.))
                                .when(i == cursor, |d| d.bg(rgb(0x393b41)))
                                .child(s.icon(icon, 15., tint))
                                .child(label(title, 13., TEXT))
                                .child(div().flex_1())
                                .child(label(shortcut, 12., SUB))
                                .on_click(cx.listener(move |s, _, w, cx| s.execute(&cmd, w, cx)))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(state.scroll.clone())
            .h(px(h.min(rows as f32) * 32.));
            panel = panel.child(list)
        }
        Some(
            col()
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x00000070))
                .pt(px(52.))
                .items_center()
                .child(panel),
        )
    }

    fn empty(&self, cx: &mut Context<Self>) -> Div {
        let filtered = !self.view.query.is_empty()
            || self.view.idle_days > 0
            || self.view.min_bytes
                > if self.view.page == Page::Duplicates {
                    self.matches.min
                } else {
                    0
                };
        let text = if self.filter_task.is_some() {
            "Filtering…"
        } else if filtered {
            "No matches in this view"
        } else if let Some(j) = self
            .job
            .as_ref()
            .filter(|j| !j.hash || self.view.page == Page::Duplicates)
        {
            if j.hash {
                "Checking matching file contents…"
            } else {
                "Scanning locations…"
            }
        } else if self.data.count() == 0 || self.data.files == 0 && !self.data.errors.is_empty() {
            "No readable files here"
        } else {
            match self.view.page {
                Page::Review => "No generated folders to review",
                Page::Duplicates if self.matches.min == 0 => "No files checked yet",
                Page::Duplicates if self.matches.partial => "Stopped before finding any matches",
                Page::Duplicates => "No matching file contents at this size",
                Page::Worktrees => "No linked worktrees found",
                Page::Repos => "No repositories found",
                Page::Large => "No files using 10 MB or more",
                Page::Skipped => "No folders skipped",
                _ => "No files in this view",
            }
        };
        col()
            .flex_1()
            .justify_center()
            .items_center()
            .gap(px(13.))
            .text_color(rgb(SUB))
            .child(self.icon("tray", 28., MUTED))
            .child(text)
            .when(filtered, |d| {
                d.child(
                    button("reset")
                        .child(label("Clear filters", 13., GOLD))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.view.query.clear();
                            s.view.min_bytes = 0;
                            s.view.idle_days = 0;
                            s.searching = false;
                            s.reorder(cx)
                        })),
                )
            })
            .when(self.data.files == 0 && self.job.is_none(), |d| {
                d.child(
                    button("pick")
                        .child(label("Choose locations…", 13., GOLD))
                        .on_click(cx.listener(|s, _, _, cx| s.choose(cx))),
                )
            })
    }

    fn footer(&self, small: bool, cx: &mut Context<Self>) -> Div {
        let skipped = self.data.errors.len() + self.data.missed as usize;
        if self.selection.count > 0 && !self.scanning() {
            return row()
                .flex_none()
                .h(px(40.))
                .px(px(12.))
                .gap(px(8.))
                .border_t_1()
                .border_color(rgb(LINE))
                .bg(rgb(SIDE))
                .child(
                    button("deselect")
                        .p_0()
                        .w(px(20.))
                        .child(self.icon("xmark.circle.fill", 15., SUB))
                        .tooltip(tip("Clear selection   Esc"))
                        .on_click(
                            cx.listener(|s, _, w, cx| s.execute(&Command::NoneSelected, w, cx)),
                        ),
                )
                .child(label(
                    format!("{} selected", count(self.selection.count)),
                    12.5,
                    TEXT,
                ))
                .child(label(bytes(self.selection.bytes), 12., SUB))
                .child(div().flex_1())
                .when(self.can_review(), |d| {
                    d.child(self.generated_button(small, cx))
                })
                .when(!small, |d| {
                    d.child(
                        button("copy-selection")
                            .child(self.icon("doc.on.doc", 13., SUB))
                            .child(label("Copy paths", 12., SUB))
                            .on_click(cx.listener(|s, _, w, cx| s.execute(&Command::Copy, w, cx))),
                    )
                })
                .child(
                    button("trash")
                        .h(px(28.))
                        .bg(rgb(0x492c2d))
                        .child(self.icon("trash", 14., 0xff9e99))
                        .child(label(
                            if self.moving {
                                "Moving…"
                            } else {
                                "Move to Trash"
                            },
                            12.5,
                            0xffaaa4,
                        ))
                        .tooltip(tip("Move to Trash   ⌘⌫"))
                        .on_click(cx.listener(|s, _, w, cx| s.execute(&Command::Trash, w, cx))),
                );
        }
        let message = if let Some(j) = &self.job {
            let count = count(j.progress.count.load(Relaxed) as usize);
            let secs = j.start.elapsed().as_secs_f32();
            if j.hash {
                let total = j.progress.candidates.load(Relaxed);
                if total == 0 {
                    "Grouping files by size…".into()
                } else if self.view.page == Page::Duplicates {
                    format!(
                        "{count} of {}   ·   {} read   ·   {secs:.1}s",
                        self::count(total as usize),
                        bytes(self.matches.stats.bytes_read.load(Relaxed))
                    )
                } else {
                    format!(
                        "Duplicates   ·   {count} of {}   ·   {secs:.1}s",
                        self::count(total as usize)
                    )
                }
            } else if self.live() {
                format!("Scanning   ·   {count} items   ·   {secs:.1}s")
            } else {
                format!("Refreshing   ·   {count} items   ·   {secs:.1}s")
            }
        } else if let Some(s) = &self.notice {
            s.clone()
        } else if self.view.page == Page::Duplicates && self.matches.min > 0 {
            format!(
                "{} cached   ·   {} read   ·   {:.2}s",
                count(self.matches.stats.reused.load(Relaxed) as usize),
                bytes(self.matches.stats.bytes_read.load(Relaxed)),
                self.matches.elapsed.as_secs_f32()
            )
        } else {
            format!(
                "{}{} files   ·   {:.1}s",
                if self.data.stalled > 0 {
                    "Partial   ·   "
                } else {
                    ""
                },
                count(self.data.files),
                self.data.elapsed.as_secs_f32()
            )
        };
        row()
            .flex_none()
            .h(px(31.))
            .px(px(14.))
            .gap(px(8.))
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(SIDE))
            .child(dot(
                if self.job.is_some() || self.notice.is_some() || skipped > 0 {
                    GOLD
                } else {
                    GREEN
                },
            ))
            .child(
                clip()
                    .text_color(rgb(SUB))
                    .text_size(px(11.5))
                    .child(message.clone()),
            )
            .child(div().flex_1())
            .when(
                self.job.as_ref().is_some_and(|j| j.hash)
                    && !matches!(self.view.page, Page::Duplicates | Page::Matches(_)),
                |d| {
                    d.child(
                        button("checking")
                            .h(px(24.))
                            .child(label(
                                format!("{} groups", count(self.matches.groups.len())),
                                11.5,
                                GOLD,
                            ))
                            .tooltip(tip("View duplicates"))
                            .on_click(cx.listener(|s, _, _, cx| s.go(Page::Duplicates, cx))),
                    )
                },
            )
            .when(!small && self.job.is_none(), |d| {
                d.child(label(
                    if self.view.page == Page::Duplicates {
                        "Logical sizes include shared blocks"
                    } else {
                        "Sizes include shared space"
                    },
                    11.5,
                    MUTED,
                ))
            })
            .when(skipped > 0, |d| {
                d.child(
                    button("skipped")
                        .child(self.icon("lock", 12., GOLD))
                        .child(label(format!("{} skipped", count(skipped)), 11.5, GOLD))
                        .on_click(cx.listener(|s, _, _, cx| s.go(Page::Skipped, cx))),
                )
            })
            .child(readout(Some(format!("{message}. {skipped} skipped."))))
    }
}

impl Render for Strata {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let total = f32::from(w.viewport_size().width);
        let side = total >= 850.;
        let width = if side { total - SIDE_W } else { total };
        let small = width < 590.;
        let short = w.viewport_size().height < px(500.);
        let show_live = self.live()
            && matches!(
                self.view.page,
                Page::Overview | Page::Review | Page::Worktrees | Page::Repos
            );
        let overview = self.view.page == Page::Overview;
        let mut body = col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.titlebar(side, width, cx))
            .when(!side, |d| d.child(self.tabs(width, cx)))
            .when(overview, |d| {
                d.child(self.chart(width, !side && !short, cx))
            });
        if show_live {
            body = body.child(self.loading(width, cx));
        } else {
            if !overview {
                body = body.child(self.heading(small, cx));
            }
            if self.rows.is_empty() {
                body = body.child(self.empty(cx))
            } else {
                if self.view.page != Page::Skipped {
                    body = body.child(self.columns(width, cx))
                }
                let list = uniform_list(
                    "items",
                    self.rows.len(),
                    cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                        range.map(|i| s.item(i, width, cx)).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(self.view.scroll.clone())
                .min_h_0()
                .flex_1();
                body = body.child(list);
            }
        }
        row()
            .relative()
            .size_full()
            .font(self.font.clone())
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .bg(rgb(BG))
            .whitespace_nowrap()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(Self::execute))
            .on_action(|_: &Minimize, w, _| w.minimize_window())
            .when(side, |d| d.child(self.sidebar(cx)))
            .child(body.child(self.footer(width < 660., cx)))
            .when(self.nav && !side, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(rgba(0x00000055))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, _, cx| {
                                s.nav = false;
                                cx.notify()
                            }),
                        ),
                )
                .child(
                    self.sidebar(cx)
                        .absolute()
                        .left_0()
                        .top_0()
                        .occlude()
                        .shadow_lg()
                        .on_mouse_down_out(cx.listener(|s, _, _, cx| {
                            s.nav = false;
                            cx.notify()
                        })),
                )
            })
            .children(self.context_menu(cx))
            .children(self.palette_panel(total, f32::from(w.viewport_size().height), cx))
            .child(readout(None))
    }
}

//! The menu bar, palette, contextual menus and buttons use the same actions.
use crate::{
    app::{
        Page::{self, *},
        Panel, Sort, Strata,
    },
    engine::{AUTO_MIN, Order},
    field::*,
    index::{GONE, LISTED},
    kind::KINDS,
    mac,
};
use gpui::{prelude::*, *};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Action)]
#[action(no_json)]
pub enum Cmd {
    Go(Page),
    Choose,
    Startup,
    Rescan,
    Stop,
    Automatic,
    Recheck,
    Check(u64),
    Settings,
    Palette,
    Filter,
    All,
    Clear,
    Copy,
    Reveal,
    Open,
    Focus,
    Trash,
    Why,
    CopyCommand,
    Safe,
    Undo,
    EmptyTrash,
    Dismiss,
    Since(u32),
    Back,
    Keep,
    Review,
    By(Sort),
    Minimum(u64),
    Idle(u32),
    Reset,
    Usage,
    Accept,
    Cancel,
    Next,
    Prev,
    ExtendUp,
    ExtendDown,
    Toggle,
    Left,
    Right,
    Cut,
    Paste,
    Minimize,
    Close,
    Quit,
    Hide,
}
use Cmd::*;
pub const PAGES: [Page; 8] = [
    Overview, Browse, Cleanup, Duplicates, Large, Worktrees, Repos, Changes,
];
pub const PERIODS: [Cmd; 3] = [Since(1), Since(7), Since(30)];
pub const ITEM: &[Cmd] = &[
    Open,
    Why,
    Reveal,
    Copy,
    CopyCommand,
    Focus,
    Review,
    Keep,
    Safe,
    All,
    Clear,
    Trash,
];
pub const FILTERS: &[Cmd] = &[
    Minimum(100_000_000),
    Minimum(1_000_000_000),
    Idle(30),
    Idle(90),
    Reset,
];
pub const SORTS: &[Cmd] = &[By(Sort::Size), By(Sort::Last), By(Sort::Name)];
pub const CHECKS: &[Cmd] = &[Check(AUTO_MIN), Check(LISTED), Check(1), Automatic, Recheck];
const FILE: &[Cmd] = &[
    Choose, Startup, Rescan, Stop, Recheck, Automatic, Open, Focus, Review, Reveal, Why, Trash,
    EmptyTrash, Close,
];
const EDIT: &[Cmd] = &[Undo, Filter, All, Clear, Keep, Copy, Cut, Paste];
const NAV: &[Cmd] = &[
    Next, Prev, ExtendUp, ExtendDown, Toggle, Left, Right, Accept, Cancel,
];

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Overview => "Overview",
            Browse => "Browse",
            Folder(_) => "Folder",
            Category(k) => k.name(),
            Large => "Large files",
            Cleanup => "Cleanup",
            Changes => "Changes",
            Generated => "Generated files",
            Repos => "Repositories",
            Worktrees => "Worktrees",
            Skipped => "Skipped folders",
            Duplicates => "Duplicates",
            Group(_) => "Compare copies",
        }
    }
}

impl Cmd {
    pub fn info(self) -> (&'static str, &'static str) {
        match self {
            Go(p) => (
                p.title(),
                PAGES.iter().position(|&a| a == p).map_or("", |i| {
                    [
                        "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8",
                    ][i]
                }),
            ),
            Choose => ("Choose drives or folders…", "cmd-o"),
            Startup => ("Scan startup disk", ""),
            Rescan => ("Rescan", "cmd-r"),
            Stop => ("Stop and keep results", "cmd-."),
            Automatic => ("Automatic duplicate checks", ""),
            Recheck => ("Recheck duplicates", "cmd-shift-d"),
            Check(AUTO_MIN) => ("Compare files 10 MB and up", ""),
            Check(LISTED) => ("Compare files 1 MB and up", ""),
            Check(_) => ("Compare all sizes", ""),
            Settings => ("Open Full Disk Access", ""),
            Palette => ("Commands…", "cmd-k"),
            Filter => ("Filter", "cmd-f"),
            All => ("Select all", "cmd-a"),
            Clear => ("Deselect all", "cmd-shift-a"),
            Copy => ("Copy paths", "cmd-c"),
            Reveal => ("Show in Finder", "cmd-shift-r"),
            Open => ("Open selection", "cmd-down"),
            Focus => ("Scan this folder", ""),
            Trash => ("Move to Trash…", "cmd-backspace"),
            Why => ("What is this?", "cmd-i"),
            CopyCommand => ("Copy command", ""),
            Safe => ("Select all safe", ""),
            Undo => ("Undo last move to the Trash", "cmd-z"),
            EmptyTrash => ("Delete for good what Strata moved to the Trash…", ""),
            Dismiss => ("Dismiss", ""),
            Since(1) => ("Day", ""),
            Since(7) => ("Week", ""),
            Since(_) => ("Month", ""),
            Back => ("Back", "cmd-["),
            Keep => ("Select all but newest", ""),
            Review => ("Review generated files", "cmd-shift-g"),
            By(Sort::Name) => ("Name", ""),
            By(Sort::Last) => ("Changed", ""),
            By(Sort::Size) => ("Size", ""),
            Minimum(100_000_000) => ("100 MB and up", ""),
            Minimum(_) => ("1 GB and up", ""),
            Idle(30) => ("Idle for 30 days", ""),
            Idle(_) => ("Idle for 90 days", ""),
            Reset => ("Clear filters", ""),
            Usage => ("About disk usage", ""),
            Accept => ("Open or confirm", "enter"),
            Cancel => ("Cancel", "escape"),
            Next => ("Next item", "down"),
            Prev => ("Previous item", "up"),
            ExtendUp => ("Extend selection up", "shift-up"),
            ExtendDown => ("Extend selection down", "shift-down"),
            Toggle => ("Toggle selection", "space"),
            Left => ("Go back", "left"),
            Right => ("Open item", "right"),
            Cut => ("Cut", "cmd-x"),
            Paste => ("Paste", "cmd-v"),
            Minimize => ("Minimize", "cmd-m"),
            Close => ("Close window", "cmd-w"),
            Quit => ("Quit Strata", "cmd-q"),
            Hide => ("Hide Strata", "cmd-h"),
        }
    }
}

pub fn init(cx: &mut App) {
    let views = [Palette, Back]
        .into_iter()
        .chain(PAGES.map(Go))
        .chain([Go(Skipped), Usage, Settings])
        .collect::<Vec<_>>();
    let mut bar = vec![];
    for (name, commands) in [
        ("Strata", &[Hide, Quit][..]),
        ("File", FILE),
        ("Edit", EDIT),
        ("View", &views),
        ("Navigate", NAV),
        ("Window", &[Minimize]),
    ] {
        let items = commands
            .iter()
            .map(|&cmd| {
                let (label, key) = cmd.info();
                if !key.is_empty() {
                    cx.bind_keys([KeyBinding::new(
                        key,
                        cmd,
                        (cmd == Toggle).then_some("!Typing"),
                    )]);
                }
                MenuItem::action(label, cmd)
            })
            .collect::<Vec<_>>();
        bar.push(Menu::new(name).items(items));
    }
    cx.set_menus(bar);
    cx.bind_keys([
        KeyBinding::new("/", Filter, Some("!Typing")),
        KeyBinding::new("backspace", Back, Some("!Typing")),
    ]);
    let bind = |key: String, action: Box<dyn Action>, cx: &mut App| {
        let ctx = KeyBindingContextPredicate::parse("Typing").unwrap();
        let binding = KeyBinding::load(&key, action, Some(ctx.into()), false, None, cx).unwrap();
        cx.bind_keys([binding]);
    };
    for (step, held) in [
        (Step::Letter, ""),
        (Step::Word, "alt-"),
        (Step::Line, "cmd-"),
    ] {
        for (forward, arrow, erase) in [(false, "left", "backspace"), (true, "right", "delete")] {
            for (select, shift) in [(true, "shift-"), (false, "")] {
                bind(
                    format!("{held}{shift}{arrow}"),
                    Box::new(MoveCaret {
                        step,
                        forward,
                        select,
                    }),
                    cx,
                );
            }
            bind(
                format!("{held}{erase}"),
                Box::new(Erase { step, forward }),
                cx,
            );
        }
    }
}

impl Strata {
    pub fn selectable(&self) -> bool {
        !matches!(self.query.page, Skipped | Duplicates | Changes)
    }
    pub fn available(&self, cmd: Cmd) -> bool {
        let one = self.current().filter(|&id| {
            id != GONE && (self.query.page == Cleanup || !self.movable(id) || self.goes(id))
        });
        let any = !self.picked.ids.is_empty();
        let folder = one.is_some_and(|id| self.query.page != Skipped && self.disk[id].dir());
        match cmd {
            Open => one.is_some() || self.focused_group().is_some(),
            Reveal => one.is_some(),
            Why => {
                one.is_some()
                    || self.focused_group().is_some()
                    || matches!(self.query.page, Folder(_))
            }
            CopyCommand => self.command_text().is_some(),
            Since(_) => self.query.page == Changes,
            Safe => {
                self.query.page == Cleanup
                    && self.rows.iter().any(|&id| {
                        self.advice(id).is_some_and(|a| {
                            a.verdict == crate::advice::Verdict::Safe && self.movable(id)
                        })
                    })
            }
            Copy => any || one.is_some(),
            Focus => folder,
            Review => {
                self.picked.projects > 0
                    || !any
                        && matches!(self.query.page,Folder(i) if self.disk.projects.get(&i).is_some_and(|p|!p.generated.is_empty()))
            }
            Keep => matches!(self.query.page, Group(_)) && self.newest.is_some(),
            Trash => any && !self.status.partial,
            Clear => any,
            All => {
                self.selectable()
                    && !self.rows.is_empty()
                    && (self.query.page != Cleanup || self.available(Safe))
            }
            Back => !self.history.is_empty(),
            Stop => self.status.scan.is_some() || self.status.search.is_some(),
            Check(1) if self.disk.keep > 1 => false,
            Recheck | Check(_) => !self.disk.is_empty() && self.status.scan.is_none(),
            Rescan | Automatic => self.status.scan.is_none(),
            Usage => self.disk.startup_used().is_some(),
            Idle(_) | Minimum(_) => !matches!(self.query.page, Skipped | Changes),
            Reset => self.query.filtered() || self.editing,
            By(_) => !matches!(self.query.page, Skipped | Cleanup | Changes),
            _ => true,
        }
    }

    pub fn checked(&self, c: Cmd) -> bool {
        match c {
            Automatic => self.auto,
            Since(days) => self.query.period == days,
            Check(n) => n == self.check_min(),
            Minimum(n) => self.query.min == n,
            Idle(n) => self.query.days == n,
            By(sort) => self.query.sort == sort,
            Go(p) => p == self.query.page,
            _ => false,
        }
    }

    pub fn check_min(&self) -> u64 {
        if self.threshold == 0 {
            AUTO_MIN
        } else {
            self.threshold
        }
    }

    pub fn choices(&self) -> Vec<Cmd> {
        if let Some(Panel::Menu(items, _)) = &self.panel {
            return items.clone();
        }
        let text = self.search.to_lowercase();
        ITEM.iter()
            .copied()
            .chain([Filter, Back, Stop, Undo, EmptyTrash])
            .chain(PERIODS)
            .chain(PAGES.map(Go))
            .chain([Go(Skipped), Choose, Startup, Rescan, Settings, Usage])
            .chain(CHECKS.iter().chain(SORTS).chain(FILTERS).copied())
            .chain(KINDS.map(|k| Go(Category(k))))
            .filter(|&c| {
                !(c == All && self.query.page == Cleanup)
                    && self.available(c)
                    && c.info().0.to_lowercase().contains(&text)
            })
            .collect()
    }

    pub fn menu(&mut self, items: &[Cmd], at: Point<Pixels>, cx: &mut Context<Self>) {
        let items: Vec<_> = items
            .iter()
            .copied()
            .filter(|&c| !(c == All && self.query.page == Cleanup) && self.available(c))
            .collect();
        if !items.is_empty() {
            self.editing = false;
            self.menu_index = 0;
            self.menu_scroll = Default::default();
            self.operation = None;
            self.panel = Some(Panel::Menu(items, at));
            cx.notify();
        }
    }

    pub fn refilter(&mut self, cx: &mut Context<Self>) {
        self.picked = Default::default();
        self.scroll = Default::default();
        // Without a filter, there can be more than what matched the last one.
        self.known &= self.query.filtered();
        self.rebuild(cx);
    }

    fn path(&self, id: u32) -> PathBuf {
        if self.query.page == Skipped {
            self.disk.errors[id as usize].0.clone()
        } else {
            self.disk.path(id)
        }
    }

    pub fn command_text(&self) -> Option<&str> {
        if let Some(Panel::Details(found)) = &self.panel {
            return found.advice.tool.or(found.advice.back.as_deref());
        }
        if self.query.page == Skipped {
            return None;
        }
        self.advice(self.current()?)?.tool
    }

    fn edit(&mut self, cmd: Cmd, cx: &mut Context<Self>) -> bool {
        if !self.typing() {
            return false;
        }
        let field = if self.panel.is_some() {
            &mut self.search
        } else {
            &mut self.field
        };
        match cmd {
            All => field.select_all(),
            Undo => {}
            Copy | Cut => {
                if !field.selected().is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(field.selected().to_owned()));
                    if cmd == Cut {
                        self.type_text(|f| f.insert(""), cx);
                    }
                }
            }
            Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    self.type_text(|f| f.insert(&text), cx);
                }
            }
            _ => return false,
        }
        true
    }

    pub fn run(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        match cmd {
            Hide => return cx.hide(),
            Minimize => return w.minimize_window(),
            Quit | Close if matches!(self.panel, Some(Panel::Moving(_))) => return,
            Quit => return cx.quit(),
            Close => return w.remove_window(),
            _ => {}
        }
        if self.edit(cmd, cx) {
            return;
        }
        if self.inspector(w.viewport_size().width)
            && !matches!(cmd, Copy | CopyCommand | Next | Prev | Accept | Cancel)
        {
            self.panel = None;
            self.operation = None;
        }
        if self.panel.is_some() {
            if matches!(self.panel, Some(Panel::Moving(_))) {
                return;
            }
            if cmd == Cancel || cmd == Palette && matches!(self.panel, Some(Panel::Palette)) {
                self.panel = None;
                self.operation = None;
                return;
            }
            if matches!(self.panel, Some(Panel::Failed(_)))
                && cmd == Undo
                && self.receipt.as_ref().is_some_and(|r| r.undo.is_some())
            {
                self.undo(cx);
                return;
            }
            if matches!(self.panel, Some(Panel::Details(_))) {
                if matches!(cmd, Copy | CopyCommand)
                    && let Some(text) = self.command_text()
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                }
                if matches!(cmd, Next | Prev) {
                    let mut offset = self.detail_scroll.offset();
                    offset.y += px(if cmd == Next { -48. } else { 48. });
                    self.detail_scroll.set_offset(offset);
                }
            }
            if matches!(cmd, Next | Prev) {
                let count = match &self.panel {
                    Some(Panel::Confirm(plan)) => plan.rows.len(),
                    Some(Panel::Empty(items)) => items.len(),
                    Some(Panel::Failed(outcome)) => outcome.failed.len(),
                    _ => 0,
                };
                if count > 0 {
                    self.menu_index = step(self.menu_index, cmd == Next, count);
                    self.menu_scroll
                        .scroll_to_item(self.menu_index, ScrollStrategy::Top);
                    return;
                }
            }
            if let Some(Panel::Confirm(plan)) = &mut self.panel
                && matches!(cmd, Toggle | Left | Right)
            {
                let expand = (cmd != Toggle).then_some(cmd == Right);
                plan.disclose(self.menu_index, expand);
                return;
            }
            if matches!(self.panel, Some(Panel::Confirm(..) | Panel::Empty(_))) {
                if cmd == Accept {
                    self.confirm(cx);
                }
                return;
            }
            if !matches!(self.panel, Some(Panel::Menu(..) | Panel::Palette)) {
                if cmd == Accept {
                    self.panel = None;
                    self.operation = None;
                }
                return;
            }
            if matches!(cmd, Next | Prev | Accept) {
                let choices = self.choices();
                if cmd == Accept {
                    if let Some(&c) = choices.get(self.menu_index) {
                        self.panel = None;
                        self.run(c, w, cx);
                    }
                } else {
                    self.menu_index = step(self.menu_index, cmd == Next, choices.len());
                    self.menu_scroll
                        .scroll_to_item(self.menu_index, ScrollStrategy::Top);
                }
                return;
            }
            self.panel = None;
        }
        if !self.available(cmd) {
            return;
        }
        let typing = self.editing;
        self.editing = false;
        match cmd {
            Palette => {
                self.panel = Some(Panel::Palette);
                self.search = Default::default();
                self.menu_index = 0;
                self.menu_scroll = Default::default();
            }
            Choose => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: true,
                    prompt: Some("Scan".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = paths.await
                        && !paths.is_empty()
                    {
                        this.update(cx, |s, _| s.order(Order::Open(paths))).ok();
                    }
                })
                .detach();
            }
            Startup => self.order(Order::Open(vec!["/".into()])),
            Rescan => self.order(Order::Rescan),
            Stop => self.order(if self.status.scan.is_some() {
                Order::StopScan
            } else {
                Order::StopSearch
            }),
            Automatic => {
                self.auto = !self.auto;
                mac::set_auto_check(self.auto);
                self.threshold = AUTO_MIN;
                self.order(if self.auto {
                    Order::Search(AUTO_MIN)
                } else {
                    Order::StopSearch
                });
            }
            Check(_) | Recheck => {
                self.threshold = if let Check(min) = cmd {
                    min
                } else {
                    self.check_min()
                };
                if self.query.page != Duplicates {
                    self.go(Duplicates, cx);
                }
                self.order(Order::Search(self.threshold));
            }
            Settings => cx.open_url(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
            ),
            Go(page) => self.go(page, cx),
            Review => self.go(Generated, cx),
            Left if self.fold() => {}
            Back | Left => self.back(cx),
            Cancel if !self.picked.ids.is_empty() => self.picked = Default::default(),
            Cancel if self.receipt.is_some() => self.receipt = None,
            Cancel if typing || self.query.filtered() => self.run(Reset, w, cx),
            Cancel => self.back(cx),
            Usage => self.panel = Some(Panel::Usage),
            All | Safe => self.select_all(None),
            Dismiss => self.receipt = None,
            Since(days) => {
                self.query.period = days;
                self.refilter(cx);
            }
            Why if self.focused_group().is_some() => {
                let header = self.picked.cursor.unwrap();
                self.disclose(header, true);
                self.point(header + 1);
                self.scroll.list.scroll_to_reveal_item(header + 1);
                self.explain(self.current().unwrap(), cx);
            }
            Why => match (self.current(), self.query.page) {
                (Some(id), Skipped) => {
                    let (path, why) = &self.disk.errors[id as usize];
                    self.panel = Some(Panel::Error(format!(
                        "{} · {why}",
                        crate::text::place(path)
                    )));
                }
                (Some(id), _) | (None, Folder(id)) => self.explain(id, cx),
                _ => {}
            },
            CopyCommand => {
                if let Some(text) = self.command_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                }
            }
            Undo => self.undo(cx),
            EmptyTrash => self.check_trash(cx),
            Keep => self.select_all(self.newest),
            Clear => self.picked = Default::default(),
            Next | Prev | ExtendUp | ExtendDown if self.item_count() > 0 => {
                let down = matches!(cmd, Next | ExtendDown);
                let i = self
                    .picked
                    .cursor
                    .map_or(0, |i| step(i, down, self.item_count()));
                if self.query.page == Cleanup {
                    if matches!(cmd, ExtendUp | ExtendDown) {
                        self.select(i, false, true);
                    } else {
                        self.point(i);
                    }
                    self.scroll.list.scroll_to_reveal_item(i);
                    return;
                }
                self.select(i, false, matches!(cmd, ExtendUp | ExtendDown));
                if self.query.page.mapped() && !self.query.filtered() {
                    self.scroll.list.scroll_to_reveal_item(i + 1);
                    return;
                }
                self.scroll.uniform.scroll_to_item(
                    i,
                    if down {
                        ScrollStrategy::Bottom
                    } else {
                        ScrollStrategy::Top
                    },
                );
            }
            Toggle => {
                if let Some(i) = self.picked.cursor {
                    self.select(i, true, false);
                }
            }
            Open | Accept | Right | Reveal | Focus => {
                if self.query.page == Cleanup {
                    let i = *self.picked.cursor.get_or_insert(0);
                    let Some(line) = self.cleanup.visible.get(i) else {
                        self.picked.cursor = None;
                        return;
                    };
                    if line.id.is_none() {
                        let open = self.expanded(&self.cleanup.groups[line.group]);
                        if open && cmd == Right {
                            self.run(Next, w, cx);
                        } else {
                            self.disclose(i, !open);
                        }
                        return;
                    }
                }
                if let Some(id) = self.current().or_else(|| self.rows.first().copied()) {
                    if id == GONE {
                        return;
                    }
                    match (cmd, self.query.page) {
                        (Focus, _) => self.order(Order::Open(vec![self.path(id)])),
                        (Reveal, _) | (_, Skipped) => cx.reveal_path(&self.path(id)),
                        (_, Duplicates) => self.go(Group(id), cx),
                        _ if self.disk[id].dir() => self.go(Folder(id), cx),
                        _ => cx.reveal_path(&self.path(id)),
                    }
                }
            }
            Copy => {
                if self.picked.ids.is_empty() {
                    if let Some(id) = self.current() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.path(id).to_string_lossy().into_owned(),
                        ));
                    }
                } else {
                    let (disk, ids) = (self.disk.clone(), self.picked.ids.clone());
                    let rows = self.rows.clone();
                    cx.spawn(async move |_, cx| {
                        let paths = smol::unblock(move || {
                            rows.iter()
                                .filter(|i| ids.contains(i))
                                .map(|&i| disk.path(i).to_string_lossy().into_owned())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .await;
                        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(paths)));
                    })
                    .detach();
                }
            }
            Trash => self.plan(cx),
            Filter => {
                self.editing = true;
                self.field.select_all();
            }
            By(sort) => {
                self.query.reverse = self.query.sort == sort && !self.query.reverse;
                self.query.sort = sort;
                self.scroll = Default::default();
                self.rebuild(cx);
            }
            Minimum(_) | Idle(_) | Reset => {
                match cmd {
                    Minimum(n) => self.query.min = if self.checked(cmd) { 0 } else { n },
                    Idle(n) => self.query.days = if self.checked(cmd) { 0 } else { n },
                    _ => {
                        self.field.clear();
                        self.query.text.clear();
                        self.query.min = 0;
                        self.query.days = 0;
                    }
                }
                self.refilter(cx);
            }
            _ => {}
        }
    }
}

fn step(i: usize, down: bool, n: usize) -> usize {
    if down {
        (i + 1).min(n.saturating_sub(1))
    } else {
        i.saturating_sub(1)
    }
}

use super::*;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Debug, Action)]
#[action(no_json)]
pub enum Command {
    Palette,
    Choose,
    Startup,
    Rescan,
    Finish,
    AutoCheck,
    Recheck,
    Filter,
    All,
    NoneSelected,
    Copy,
    Reveal,
    Open,
    Focus,
    Trash,
    Back,
    View(Page),
    KeepNewest,
    Generated,
}

use Command::*;

const FILE: &[Command] = &[
    Choose, Startup, Rescan, Finish, AutoCheck, Recheck, Open, Focus, Generated, Reveal, Trash,
];
const EDIT: &[Command] = &[Filter, All, NoneSelected, KeepNewest, Copy];

impl Command {
    pub fn info(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Palette => ("Commands…", "command", "cmd-k"),
            Choose => ("Scan drives or folders…", "folder.badge.plus", "cmd-o"),
            Startup => ("Scan startup disk", "internaldrive", ""),
            Rescan => ("Rescan", "arrow.clockwise", "cmd-r"),
            Finish => ("Use results so far", "stop.circle", "cmd-."),
            AutoCheck => ("Toggle automatic duplicate checks", "bolt", ""),
            Recheck => ("Recheck duplicates", "arrow.clockwise", "cmd-shift-d"),
            Filter => ("Filter this view", "magnifyingglass", "cmd-f"),
            All => ("Select all", "checkmark.square", "cmd-a"),
            NoneSelected => ("Deselect all", "square", "cmd-shift-a"),
            KeepNewest => ("Select all but newest", "checkmark.square", ""),
            Copy => ("Copy paths", "doc.on.doc", "cmd-c"),
            Reveal => ("Show in Finder", "magnifyingglass", "cmd-shift-r"),
            Open => ("Open selection", "arrow.up.right.square", "cmd-down"),
            Focus => ("Scan this folder", "scope", ""),
            Generated => ("Review generated files", "hammer", "cmd-shift-g"),
            Trash => ("Move to Trash…", "trash", "cmd-backspace"),
            Back => ("Back", "chevron.left", "cmd-["),
            View(p) => {
                let (name, icon) = p.title();
                let keys = [
                    "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7",
                ];
                let key = ui::PAGES
                    .iter()
                    .position(|&v| v == p)
                    .map_or("", |i| keys[i]);
                (name, icon, key)
            }
        }
    }

    pub fn menus(cx: &mut App) -> Vec<Menu> {
        let views: Vec<_> = [Palette, Back]
            .into_iter()
            .chain(ui::PAGES.map(View))
            .chain([View(Page::Skipped)])
            .collect();
        [("File", FILE), ("Edit", EDIT), ("View", &views)]
            .into_iter()
            .map(|(name, commands)| Menu {
                name: name.into(),
                items: commands
                    .iter()
                    .map(|&command| {
                        let (name, _, key) = command.info();
                        if !key.is_empty() {
                            cx.bind_keys([KeyBinding::new(key, command, None)])
                        }
                        MenuItem::action(name, command)
                    })
                    .collect(),
            })
            .collect()
    }
}

#[derive(Default)]
pub struct PaletteState {
    pub query: String,
    pub cursor: usize,
    pub scroll: UniformListScrollHandle,
}

#[derive(Default)]
pub struct Selection {
    checked: Vec<bool>,
    pub count: usize,
    pub bytes: u64,
    anchor: Option<usize>,
}

impl Selection {
    pub fn has(&self, i: usize) -> bool {
        self.checked.get(i).copied().unwrap_or(false)
    }

    fn set(&mut self, i: usize, value: bool, bytes: u64) {
        if self.checked[i] == value {
            return;
        }
        self.checked[i] = value;
        if value {
            self.count += 1;
            self.bytes += bytes;
        } else {
            self.count -= 1;
            self.bytes -= bytes;
        }
    }

    fn ids<'a>(&'a self, rows: &'a [u32]) -> impl Iterator<Item = u32> + 'a {
        rows.iter()
            .zip(&self.checked)
            .filter_map(|(&id, &yes)| yes.then_some(id))
    }
}

impl Strata {
    pub fn selectable(&self) -> bool {
        !matches!(
            self.view.page,
            Page::Skipped | Page::Duplicates | Page::Browse
        )
    }

    fn current(&self) -> Option<u32> {
        self.view.selected.and_then(|i| self.rows.get(i)).copied()
    }

    pub fn select(&mut self, i: usize, toggle: bool, range: bool) {
        self.searching = false;
        self.replace = false;
        self.menu = None;
        self.view.selected = Some(i);
        if !self.selectable() {
            return;
        }
        let anchor = if range {
            self.selection.anchor.unwrap_or(i)
        } else {
            i
        };
        if !toggle {
            self.selection = Selection::default()
        }
        let sel = &mut self.selection;
        if sel.checked.len() <= anchor.max(i) {
            sel.checked.resize(anchor.max(i) + 1, false);
        }
        sel.anchor = Some(anchor);
        for j in anchor.min(i)..=anchor.max(i) {
            sel.set(
                j,
                !toggle || range || !sel.has(j),
                self.data[self.rows[j]].bytes,
            )
        }
        if !sel.has(i) {
            self.view.selected = sel.checked.iter().position(|&checked| checked)
        }
    }

    pub fn show_menu(&mut self, pos: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.selection.has(pos) {
            self.select(pos, false, false);
        }
        self.view.selected = Some(pos);
        self.menu = Some((at, Target::Item(self.rows[pos])));
        cx.notify();
    }

    pub fn clear_selection(&mut self) {
        self.selection = Selection::default();
        self.view.selected = None;
        self.menu = None;
    }

    pub fn can_review(&self) -> bool {
        let generated = |id| {
            self.data
                .projects
                .get(&id)
                .is_some_and(|p| !p.generated.is_empty())
        };
        if self.selection.count == 0 {
            return matches!(self.view.page,Page::Folder(id) if generated(id));
        }
        matches!(
            self.view.page,
            Page::Worktrees | Page::Repos | Page::Overview | Page::Folder(_)
        ) && self.selection.ids(&self.rows).any(generated)
    }
    pub fn commands(&self) -> Vec<Command> {
        let query = self
            .palette
            .as_ref()
            .map(|p| p.query.to_lowercase())
            .unwrap_or_default();
        let selected = self.current();
        let dir = selected.is_some_and(|id| self.view.page != Page::Skipped && self.data[id].dir());
        let available = |cmd: &Command| match cmd {
            Back => !self.history.is_empty(),
            Finish => self.job.is_some(),
            Recheck => self.job.is_none() && self.data.files > 0,
            All => self.selectable() && !self.rows.is_empty(),
            NoneSelected => self.selection.count > 0,
            KeepNewest => matches!(self.view.page, Page::Matches(_)),
            Copy | Reveal | Open => selected.is_some(),
            Focus => dir,
            Generated => self.can_review(),
            Trash => self.selection.count > 0 && !self.scanning(),
            _ => true,
        };
        [
            Finish,
            Open,
            Reveal,
            Copy,
            All,
            KeepNewest,
            Focus,
            Generated,
            Trash,
            NoneSelected,
            Filter,
            Back,
        ]
        .into_iter()
        .chain(ui::PAGES.map(View))
        .chain([
            Choose,
            Startup,
            Rescan,
            Recheck,
            AutoCheck,
            View(Page::Skipped),
        ])
        .chain(scan::KINDS.map(|k| View(Page::Category(k))))
        .filter(available)
        .filter(|c| c.info().0.to_lowercase().contains(&query))
        .collect()
    }

    pub fn execute(&mut self, cmd: &Command, w: &mut Window, cx: &mut Context<Self>) {
        let palette = self.palette.take();
        self.menu = None;
        self.nav = false;
        cx.notify();
        let id = self.current();
        match *cmd {
            Palette => {
                if palette.is_none() {
                    self.palette = Some(Default::default());
                }
            }
            Choose => self.choose(cx),
            Startup => self.change_paths(vec!["/".into()], cx),
            Rescan => self.rescan(cx),
            AutoCheck => {
                self.auto_check = !self.auto_check;
                unsafe { strata_set_auto_check(self.auto_check) };
                if self.auto_check
                    && (self.matches.min == 0
                        || self.matches.min == AUTO_MIN && self.matches.partial)
                {
                    self.check_duplicates(AUTO_MIN, cx);
                } else if !self.auto_check
                    && self.job.as_ref().is_some_and(|j| j.hash)
                    && self.matches.min == AUTO_MIN
                {
                    self.stop(cx);
                }
            }
            Recheck if self.job.is_none() && self.data.files > 0 => {
                if self.view.page != Page::Duplicates {
                    self.go(Page::Duplicates, cx);
                }
                let min = self.view.min_bytes.max(self.matches.min);
                self.check_duplicates(if min == 0 { AUTO_MIN } else { min }, cx);
            }
            Finish => {
                if let Some(job) = &self.job {
                    if job.hash {
                        self.stop(cx)
                    } else {
                        job.progress.finished.store(true, Relaxed)
                    }
                }
            }
            Filter => {
                self.searching = true;
                self.replace = true;
            }
            All if self.searching && !self.view.query.is_empty() && palette.is_none() => {
                self.replace = true
            }
            All | KeepNewest if self.selectable() && !self.rows.is_empty() => {
                self.searching = false;
                let keep = if *cmd == KeepNewest {
                    let Page::Matches(group) = self.view.page else {
                        return;
                    };
                    self.matches.groups[&group]
                        .iter()
                        .max_by_key(|&&i| self.data[i].last)
                        .copied()
                } else {
                    None
                };
                self.clear_selection();
                self.selection.checked.resize(self.rows.len(), false);
                for (i, &id) in self.rows.iter().enumerate() {
                    if Some(id) != keep {
                        self.selection.set(i, true, self.data[id].bytes);
                        self.view.selected.get_or_insert(i);
                    }
                }
                self.selection.anchor = self.view.selected;
            }
            NoneSelected => self.clear_selection(),
            Copy if self.searching && self.replace => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.view.query.clone()))
            }
            Copy if id.is_some() => {
                let paths = if self.selection.count > 1 {
                    self.selection
                        .ids(&self.rows)
                        .map(|i| self.path(i).to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    self.path(id.unwrap()).to_string_lossy().into_owned()
                };
                cx.write_to_clipboard(ClipboardItem::new_string(paths));
            }
            Reveal => {
                if let Some(i) = id {
                    cx.reveal_path(&self.path(i))
                }
            }
            Open => {
                if let Some(i) = id {
                    self.enter(i, cx)
                }
            }
            Focus => {
                if let Some(i) = id
                    && self.view.page != Page::Skipped
                    && self.data[i].dir()
                {
                    self.change_paths(vec![self.path(i)], cx)
                }
            }
            Generated if self.can_review() => {
                let projects = if self.selection.count == 0 {
                    let Page::Folder(i) = self.view.page else {
                        return;
                    };
                    vec![i]
                } else {
                    self.selection
                        .ids(&self.rows)
                        .filter(|id| {
                            self.data
                                .projects
                                .get(id)
                                .is_some_and(|p| !p.generated.is_empty())
                        })
                        .collect()
                };
                self.push_view(
                    super::View {
                        page: Page::Review,
                        projects,
                        ..Default::default()
                    },
                    cx,
                )
            }
            Trash => self.confirm_trash(w, cx),
            Back => self.back(cx),
            View(page) => self.go(page, cx),
            _ => {}
        }
    }

    pub fn palette_key(&mut self, k: &Keystroke, w: &mut Window, cx: &mut Context<Self>) {
        let commands = self.commands();
        let p = self.palette.as_mut().unwrap();
        let last = commands.len().saturating_sub(1);
        match k.key.as_str() {
            "escape" => self.palette = None,
            "enter" => {
                if let Some(cmd) = commands.get(p.cursor.min(last)) {
                    self.execute(cmd, w, cx)
                }
            }
            "down" | "up" => {
                p.cursor = if k.key == "down" {
                    (p.cursor + 1).min(last)
                } else {
                    p.cursor.saturating_sub(1)
                };
                p.scroll.scroll_to_item(p.cursor, ScrollStrategy::Center)
            }
            _ => {
                if k.key == "backspace" {
                    p.query.pop();
                } else if let Some(s) = &k.key_char
                    && !s.chars().any(char::is_control)
                {
                    p.query.push_str(s);
                }
                p.cursor = 0;
                p.scroll = Default::default();
            }
        }
        cx.notify();
    }

    fn confirm_trash(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.moving || self.selection.count == 0 || self.scanning() {
            return;
        }
        let ids: Vec<_> = self.selection.ids(&self.rows).collect();
        let plan = match trash_plan(&self.data, &self.matches, &ids) {
            Ok(plan) => plan,
            Err(reason) => {
                drop(w.prompt(
                    PromptLevel::Warning,
                    "Selection can’t be moved",
                    Some(reason),
                    &["OK"],
                    cx,
                ));
                return;
            }
        };
        let mut detail = plan
            .iter()
            .take(5)
            .map(|&i| display_path(&self.data.path(i)))
            .collect::<Vec<_>>()
            .join("\n");
        if plan.len() > 5 {
            detail.push_str(&format!("\n…and {} more", plan.len() - 5))
        }
        let allocated = plan.iter().map(|&i| self.data[i].bytes).sum();
        detail.push_str(&format!("\n\n{} on disk. Folders include all their contents. Space stays in use until you empty the Trash.",ui::bytes(allocated)));
        let title = if plan.len() == 1 {
            "Move this item to Trash?".into()
        } else {
            format!("Move {} items to Trash?", plan.len())
        };
        let confirm = w.prompt(
            PromptLevel::Warning,
            &title,
            Some(&detail),
            &["Cancel", "Move to Trash"],
            cx,
        );
        let data = self.data.clone();
        let verify = match self.view.page {
            Page::Matches(id) => Some(self.matches.groups[&id].clone()),
            _ => None,
        };
        self.moving = true;
        cx.spawn_in(w, async move |this, cx| {
            if confirm.await != Ok(1) {
                this.update(cx, |s, cx| {
                    s.moving = false;
                    cx.notify()
                })
                .ok();
                return;
            }
            let worker = data.clone();
            let (moved, failed, first) = smol::unblock(move || {
                let mut moved = HashSet::new();
                if let Some(group) = verify
                    && !still_matches(&worker, &group)
                {
                    return (
                        moved,
                        plan.len(),
                        Some(
                            "Copies changed or became unavailable. Check duplicates again.".into(),
                        ),
                    );
                }
                let mut first = None;
                for &i in &plan {
                    let path = worker.path(i);
                    match trash::move_item(&path, worker.device(i), worker[i].inode) {
                        Ok(()) => {
                            moved.insert(i);
                        }
                        Err(e) => {
                            first.get_or_insert_with(|| format!("{}\n{e}", display_path(&path)));
                        }
                    }
                }
                let failed = plan.len() - moved.len();
                (moved, failed, first)
            })
            .await;
            this.update_in(cx, |s, w, cx| {
                s.moving = false;
                if let Some(reason) = first {
                    drop(w.prompt(
                        PromptLevel::Warning,
                        &format!("{failed} couldn’t be moved to Trash"),
                        Some(&reason),
                        &["OK"],
                        cx,
                    ));
                }
                if Arc::ptr_eq(&s.data, &data) && !moved.is_empty() {
                    s.clear_selection();
                    s.rows.retain(|i| !moved.contains(i));
                    s.rescan(cx);
                    s.notice = Some(format!("Moved {} to Trash", moved.len()));
                }
                cx.notify()
            })
            .ok();
        })
        .detach();
    }
}

// The copy the user kept may have changed while the results were open.
fn still_matches(data: &Index, ids: &[u32]) -> bool {
    let (groups, failed) = duplicates::find(
        ids.iter().map(|&i| (data[i].size, i)).collect(),
        |i| data.path(i),
        &Default::default(),
        &Default::default(),
        &Default::default(),
    );
    failed == 0 && groups.first().is_some_and(|group| group.len() == ids.len())
}

fn trash_plan(data: &Index, matches: &Matches, ids: &[u32]) -> Result<Vec<u32>, &'static str> {
    let has_directories = ids.iter().any(|&id| data[id].dir());
    let selected: HashSet<_> = if has_directories || !matches.groups.is_empty() {
        ids.iter().copied().collect()
    } else {
        HashSet::new()
    };
    let covered = |mut i: u32| loop {
        if selected.contains(&i) {
            break true;
        }
        let p = data[i].parent;
        if !has_directories || p == i {
            break false;
        }
        i = p;
    };
    if matches
        .groups
        .values()
        .any(|group| group.iter().all(|&i| covered(i)))
    {
        return Err(
            "Keep at least one copy of each duplicate. Open a group to select all but the newest.",
        );
    }
    let mut plan = Vec::new();
    for &i in ids {
        let node = &data[i];
        if node.parent == i
            || node.kind == Kind::Trash
            || node.incomplete
            || node.inode == 0
            || (node.dir() && trash::protected(&data.path(i)))
        {
            return Err(
                "Deselect protected locations, scan roots, Trash and incomplete folders. Rescan to include unread folders.",
            );
        }
        if !has_directories || !covered(node.parent) {
            plan.push(i)
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::{Matches, Selection, scan, still_matches, trash_plan};
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn selection_tracks_only_checked_rows_and_bytes() {
        let mut selection = Selection {
            checked: vec![false; 3],
            ..Default::default()
        };
        let rows = [4, 9, 8];
        selection.set(0, true, 16);
        selection.set(1, true, 32);
        selection.set(1, true, 32);
        selection.set(0, false, 16);
        assert_eq!((selection.count, selection.bytes), (1, 32));
        assert_eq!(selection.ids(&rows).collect::<Vec<_>>(), [9]);
    }

    #[test]
    fn nested_choices_and_duplicate_survivors() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("strata-plan-{}", std::process::id()));
        let folder = root.join("dir");
        fs::create_dir_all(&folder).unwrap();
        for path in [folder.join("source"), root.join("copy")] {
            fs::write(path, b"same").unwrap()
        }
        let scan = scan::scan(std::slice::from_ref(&root), &Default::default()).unwrap();
        let child = |parent: u32, name: &str| {
            scan[parent]
                .children
                .clone()
                .find(|&i| scan.name(i) == name)
                .unwrap()
        };
        let base = scan.roots[0];
        let dir = child(base, "dir");
        let source = child(dir, "source");
        let copy = child(base, "copy");
        let meta = folder.join("source").metadata().unwrap();
        assert_eq!(
            (scan.device(source), scan[source].inode),
            (meta.dev() as u32, meta.ino())
        );
        let mut matches = Matches::default();
        matches.groups.insert(source, vec![source, copy]);
        assert!(trash_plan(&scan, &matches, &[base]).is_err());
        assert!(trash_plan(&scan, &matches, &[dir, copy]).is_err());
        assert_eq!(trash_plan(&scan, &matches, &[source, dir]).unwrap(), [dir]);
        assert_eq!(trash_plan(&scan, &matches, &[copy]).unwrap(), [copy]);
        assert!(still_matches(&scan, &[source, copy]));
        fs::write(root.join("copy"), b"diff").unwrap();
        assert!(!still_matches(&scan, &[source, copy]));
        fs::remove_file(root.join("copy")).unwrap();
        assert!(!still_matches(&scan, &[source, copy]));
        fs::remove_dir_all(root).unwrap();
    }
}

//! A single list, with controls that stay in place when a scan starts or ends.
mod map;
use crate::{
    advice::{Verdict, installs},
    app::{
        Page::{self, *},
        Sort, Strata,
    },
    commands::{Cmd::*, *},
    field::{Erase, MoveCaret},
    index::{DATA, Node, Type},
    text::{age, bytes, count, place, when},
    ui::*,
};
use gpui::{prelude::*, *};
pub(crate) use map::Map;
use std::{path::Path, sync::atomic::Ordering::Relaxed};

fn drag() -> Div {
    row()
        .h(px(50.))
        .flex_none()
        .on_mouse_down(MouseButton::Left, |e, w, _| {
            if e.click_count == 2 {
                w.titlebar_double_click()
            } else {
                w.start_window_move()
            }
        })
}

fn heading(id: &'static str, s: impl Into<SharedString>) -> Stateful<Div> {
    let s = s.into();
    line()
        .id(id)
        .role(Role::Heading)
        .aria_label(s.clone())
        .font_weight(FontWeight::SEMIBOLD)
        .child(s)
}
fn title(disk: &crate::index::Listing, id: u32) -> String {
    // A place that was scanned has its whole path as its name.
    match (disk.name(id).to_str(), Path::new(disk.name(id)).file_name()) {
        (Some("/"), _) => "System volume".into(),
        (Some(DATA), _) => "Data volume".into(),
        (_, name) => {
            let name = name.unwrap_or_default().to_string_lossy();
            name.replace(['\r', '\n'], " ")
        }
    }
}

fn familiar(disk: &crate::index::Listing, id: u32) -> String {
    let node = &disk[id];
    let name = title(disk, id);
    if node.what.checkout() || node.kind == crate::kind::Kind::Apps {
        return name;
    }
    match node.what.name() {
        Some(what) => what.into(),
        // Such a folder often has the same name as the project itself.
        None if !name.contains("worktree") && disk.for_worktrees(id) => format!("{name} worktrees"),
        None => name,
    }
}

/// The color for a tick. A quiet one is for something that goes with something else, and can't stay
/// by itself.
fn tick(with: Option<u32>) -> u32 {
    if with.is_some() { MUTED } else { GOLD }
}

fn glyph(node: &Node) -> &'static str {
    use crate::kind::Kind::*;
    match node.kind {
        _ if node.what.checkout() => CODE,
        Builds => BUILD,
        Packages | Git => CODE,
        Trash => BIN,
        Disks => DRIVE,
        Media => "M3 4H21V20H3ZM3 16L9 10L14 15L17 12L21 16M15 8H16",
        Models => "M12 2L22 7V17L12 22L2 17V7ZM2 7L12 12L22 7M12 12V22",
        Caches | Databases => {
            "M3 6A9 4 0 0 1 21 6A9 4 0 0 1 3 6M3 6V18A9 4 0 0 0 21 18V6M3 12A9 4 0 0 0 21 12"
        }
        Apps => "M3 3H10V10H3ZM14 3H21V10H14ZM3 14H10V21H3ZM14 14H21V21H14Z",
        _ if node.dir() => FOLDER,
        _ => FILE,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Offer {
    pub safe: bool,
    pub amount: u64,
}

impl Offer {
    fn caption(self) -> String {
        let what = if self.safe { "safe" } else { "could go" };
        format!("{} {what}", bytes(self.amount))
    }
}

impl Strata {
    pub(crate) fn offer(&self) -> Option<Offer> {
        if self.status.partial || self.could == 0 {
            return None;
        }
        let safe = self.review?;
        let lead = safe >= self.could.div_ceil(2);
        Some(Offer {
            safe: lead,
            amount: if lead { safe } else { self.could },
        })
    }

    fn source(&self) -> String {
        match self.paths.as_slice() {
            [p] if p.to_str() != Some("/") => place(p),
            v if v.len() > 1 => format!("{} locations", v.len()),
            _ => "Startup disk".into(),
        }
    }

    fn sidebar(&self, width: f32, cx: &Context<Self>) -> Div {
        let active = match self.query.page {
            Folder(_) => Browse,
            Category(_) => Overview,
            Group(_) => Duplicates,
            Generated => Cleanup,
            Worktrees => Repos,
            p => p,
        };
        let link = |p: Page| {
            let label = if p == Repos { "Projects" } else { p.title() };
            let on = active == p;
            let color = if on { GOLD } else { SUB };
            let offer = self.offer().filter(|_| p == Cleanup);
            let review = matches!(p, Cleanup | Duplicates);
            let mut text = col().flex_1().gap(px(2.)).child(line().child(label));
            let mut spoken = label.to_owned();
            if review && !self.disk.is_empty() {
                let amount = if let Some(offer) = offer {
                    offer.caption()
                } else if p == Duplicates && self.copies.extra > 0 {
                    format!("{} in copies", bytes(self.copies.extra))
                } else if self.status.partial {
                    "Scanning…".into()
                } else if p == Duplicates && self.status.search.is_some()
                    || p == Cleanup && self.status.judging
                {
                    "Checking…".into()
                } else if p == Cleanup
                    && self
                        .judged
                        .advice
                        .iter()
                        .any(|a| a.id != crate::index::GONE)
                {
                    "Review items".into()
                } else if p == Duplicates && self.copies.min == 0 {
                    "Not checked".into()
                } else {
                    "None found".into()
                };
                spoken.push_str(&format!(", {amount}"));
                text = text.child(
                    small()
                        .text_size(px(11.5))
                        .when(offer.is_some_and(|o| o.safe), |d| {
                            d.text_color(rgb(Verdict::Safe.color()))
                        })
                        .child(amount),
                );
            }
            action(Go(p), cx)
                .role(Role::Tab)
                .aria_selected(on)
                .aria_label(spoken)
                .w_full()
                .h(px(if review { 51. } else { 34. }))
                .gap(px(10.))
                .px(px(10.))
                .text_color(rgb(if on { TEXT } else { SUB }))
                .when(on, |d| d.bg(rgb(0x353539)).font_weight(FontWeight::MEDIUM))
                .child(icon(p.icon(), 17., color))
                .child(text)
        };
        col()
            .w(px(width))
            .h_full()
            .flex_none()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(SEAM))
            .child(drag())
            .child(
                col()
                    .px(px(9.))
                    .pt(px(6.))
                    .gap(px(3.))
                    .flex_1()
                    .min_h_0()
                    .id("sidebar")
                    .overflow_y_scroll()
                    .children([Overview, Browse, Large, Repos, Changes].map(link))
                    .child(
                        small()
                            .mt(px(18.))
                            .mb(px(2.))
                            .pl(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Review"),
                    )
                    .children([Cleanup, Duplicates].map(link)),
            )
            .child(
                menu("Scan locations", [Choose, Startup], cx)
                    .m(px(9.))
                    .px(px(9.))
                    .gap(px(8.))
                    .text_color(rgb(SUB))
                    .child(icon(DRIVE, 16., MUTED))
                    .child(line().flex_1().child(self.source()))
                    .child(icon(DOWN, 12., MUTED)),
            )
    }

    fn header(&self, rail: bool, width: f32, cx: &Context<Self>) -> Div {
        let page = self.query.page;
        let label = match page {
            Group(_) if width < 430. => "Copies".into(),
            Folder(id) => title(&self.disk, id),
            Repos | Worktrees => "Projects".into(),
            _ => page.title().into(),
        };
        let typing = self.editing || !self.query.text.is_empty();
        let nav = [
            Overview, Browse, Large, Repos, Worktrees, Changes, Cleanup, Duplicates, Skipped,
        ]
        .map(Go)
        .into_iter()
        .chain([Choose, Startup, Rescan])
        .collect::<Vec<_>>();
        drag()
            .pl(px(if rail { 18. } else { 80. }))
            .pr(px(12.))
            .gap(px(3.))
            .when(!self.history.is_empty() && (!typing || width > 490.), |d| {
                d.child(action(Back, cx).child(icon("M15 5L8 12L15 19", 16., SUB)))
            })
            .when(!typing || width > 490., |d| {
                d.child(if rail {
                    heading("title", label).flex_1().text_size(px(16.))
                } else {
                    menu("Navigate", nav, cx)
                        .flex_shrink(1.)
                        .min_w_0()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(line().child(label))
                        .child(icon(DOWN, 13., SUB))
                })
            })
            .when(!rail, |d| d.child(div().flex_1()))
            .when(typing, |d| {
                d.child(
                    self.input(false, cx)
                        .w(px(if width > 500. { 210. } else { 145. })),
                )
            })
            .when(!typing, |d| {
                d.child(action(Filter, cx).child(icon(SEARCH, 17., SUB)))
            })
            .when(!matches!(page, Changes | Skipped), |d| {
                d.child(menu("Size and age filters", FILTERS, cx).child(icon(
                    FILTER,
                    18.,
                    if self.query.filtered() { GOLD } else { SUB },
                )))
            })
            .when(width > 440., |d| {
                d.child(
                    action(Rescan, cx)
                        .when(self.status.scan.is_some(), |d| d.opacity(0.35))
                        .child(icon(RELOAD, 17., SUB)),
                )
            })
            .child(action(Palette, cx).child(icon(MORE, 19., SUB)))
    }

    fn tools(&self, width: f32, cx: &Context<Self>) -> Div {
        let page = self.query.page;
        let mut bar = row().flex_none().px(px(13.)).gap(px(4.)).h(px(38.));
        let amount = |n, what: &str| {
            if n > 0 {
                format!("{} {what}", bytes(n))
            } else {
                String::new()
            }
        };
        let info = match page {
            Overview => "Largest items".into(),
            Repos | Worktrees => {
                for (p, name) in [(Repos, "Repositories"), (Worktrees, "Worktrees")] {
                    bar = bar.child(
                        action(Go(p), cx)
                            .text_size(px(12.))
                            .child(name)
                            .when(p == page, |d| d.bg(rgb(SEAM)).text_color(rgb(GOLD))),
                    );
                }
                String::new()
            }
            Duplicates => {
                let min = self.check_min();
                let label = if min == 1 {
                    "All sizes".into()
                } else {
                    format!("{} MB+", min / 1_000_000)
                };
                bar = bar.child(
                    menu("Duplicate settings", CHECKS, cx)
                        .bg(rgb(SEAM))
                        .child(label)
                        .child(icon(DOWN, 12., SUB)),
                );
                amount(self.copies.extra, "in extra copies")
            }
            Group(_) => {
                bar = bar.child(action(Keep, cx).text_color(rgb(GOLD)).child(Keep.info().0));
                String::new()
            }
            Skipped => {
                bar = bar.child(
                    action(Settings, cx)
                        .text_color(rgb(GOLD))
                        .child(Settings.info().0),
                );
                String::new()
            }
            Folder(id) => {
                if self.picked.ids.is_empty() && self.available(Review) {
                    bar = bar.child(
                        action(Review, cx)
                            .child("Generated files")
                            .text_color(rgb(GOLD)),
                    );
                }
                place(&self.disk.path(id))
            }
            Cleanup => {
                let offer = self.offer().filter(|_| !self.query.filtered());
                if self.available(Safe) {
                    let select = action(Safe, cx).child(Safe.info().0);
                    bar = bar.child(select.when(offer.is_none_or(|o| o.safe), |d| {
                        d.text_color(rgb(GOLD)).bg(rgb(0x433527))
                    }));
                }
                match offer {
                    Some(o) if o.safe => {
                        format!("{} back after emptying the Trash", bytes(o.amount))
                    }
                    Some(o) => {
                        let safe = self.review.unwrap_or_default();
                        if safe > 0 {
                            format!("{} · {} safe", o.caption(), bytes(safe))
                        } else {
                            o.caption()
                        }
                    }
                    None if self.status.judging && !self.rows.is_empty() => {
                        "Checking what comes back…".into()
                    }
                    _ => String::new(),
                }
            }
            Changes => {
                for cmd in PERIODS {
                    bar = bar.child(
                        action(cmd, cx)
                            .text_size(px(12.))
                            .child(cmd.info().0)
                            .when(self.checked(cmd), |d| d.bg(rgb(SEAM)).text_color(rgb(GOLD))),
                    );
                }
                self.compared
                    .map_or_else(String::new, |time| format!("Since {}", when(time)))
            }
            Generated => amount(self.sum, "to review"),
            Large => amount(self.sum, "in files of 10 MB or more"),
            Category(k) => amount(self.disk.totals[k as usize], "in files"),
            Browse => self.source(),
        };
        let sorted = By(self.query.sort);
        bar = bar.child(
            line()
                .flex_1()
                .pl(px(5.))
                .text_color(rgb(if page == Overview { TEXT } else { SUB }))
                .font_weight(FontWeight::MEDIUM)
                .child(info),
        );
        if self.available(sorted) && !self.rows.is_empty() {
            if width >= 650.
                && self.query.sort != Sort::Last
                && !matches!(page, Group(_) | Duplicates)
            {
                bar = bar.child(
                    action(By(Sort::Last), cx)
                        .text_color(rgb(MUTED))
                        .text_size(px(12.))
                        .child("Changed"),
                );
            }
            bar = bar.child(
                menu("Sort", SORTS, cx)
                    .text_size(px(12.))
                    .text_color(rgb(SUB))
                    .child(if page == Duplicates && self.query.sort == Sort::Size {
                        "Extra"
                    } else {
                        sorted.info().0
                    })
                    .child(icon(
                        if self.query.reverse ^ (self.query.sort != Sort::Size) {
                            "M5 15L12 8L19 15"
                        } else {
                            DOWN
                        },
                        12.,
                        MUTED,
                    )),
            );
        }
        bar
    }

    pub(crate) fn cleanup_name(&self, id: u32) -> String {
        let node = &self.disk[id];
        let name = || title(&self.disk, id);
        if node.what.checkout() {
            return name();
        }
        if !node.dir() && installs(&self.disk.path(id)) {
            return format!("{} · Installer", name());
        }
        if self.disk[node.parent].what.each() && node.kind == crate::kind::Kind::Caches {
            return format!("{} cache", name());
        }
        node.what.name().map_or_else(name, str::to_owned)
    }

    fn suggestion(&self, i: usize, width: f32, cx: &Context<Self>) -> Div {
        let lines = &self.cleanup.visible;
        let item = lines[i];
        let group = &self.cleanup.groups[item.group];
        let standing = group.standing();
        let first = i == 0 || self.cleanup.groups[lines[i - 1].group].standing() != standing;
        let child = item.id.is_some() && group.count > 1;
        let open = self.expanded(group);
        let cursor = self.picked.cursor == Some(i);
        // What is around it takes it along, so it can't stay by itself.
        let along = item.id.and_then(|id| self.goes_with(id));
        let (name, path, why, size, back, tool, choice) = if let Some(id) = item.id {
            let Some(a) = self.advice(id) else {
                return div();
            };
            let node = &self.disk[id];
            let path = self.disk.path(id);
            (
                self.cleanup_name(id),
                place(&path),
                along.map_or_else(
                    || a.why.clone(),
                    |id| format!("Goes with {}.", title(&self.disk, id)),
                ),
                node.bytes,
                self.alone(id),
                a.tool,
                self.movable(id).then(|| self.goes(id).into()),
            )
        } else {
            (
                format!("{} · {}", group.name, count(group.count as u64)),
                String::new(),
                group.why.clone(),
                group.bytes,
                group.frees,
                None,
                self.group_choice(group),
            )
        };
        let amount = standing.amount(size, back);
        let spoken = format!("{}, {name}, {path}. {why} {amount}", standing.name());
        let selected = choice == Some(Toggled::True);
        let mut entry = row()
            .id(("suggestion", i))
            .role(Role::ListBoxOption)
            .aria_selected(selected)
            .aria_label(spoken.clone())
            .aria_position_in_set(i + 1)
            .aria_size_of_set(lines.len())
            .border_1()
            .border_color(rgba(0))
            .when(cursor, |d| d.border_color(rgb(0x75767e)))
            .when(cursor && self.panel.is_none(), |d| {
                d.aria_active_descendant()
            })
            .rounded(px(7.))
            .gap(px(9.))
            .py(px(7.))
            .pr(px(9.))
            .pl(px(if child { 29. } else { 9. }))
            .when(selected, |d| d.bg(rgb(0x26272b)))
            .hover(|s| s.bg(rgb(if selected { 0x333438 } else { 0x202124 })))
            .tooltip(tip(spoken))
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                s.editing = false;
                if item.id.is_none() {
                    s.disclose(i, !open);
                } else if e.click_count() >= 2 {
                    s.point(i);
                    s.run(Open, w, cx);
                } else if choice.is_none() {
                    s.point(i);
                    s.run(Why, w, cx);
                } else {
                    s.select(i, true, e.modifiers().shift);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    if let Some(id) = item.id
                        && !s.goes(id)
                    {
                        s.select(i, false, false);
                    }
                    s.point(i);
                    s.menu(ITEM, e.position, cx);
                }),
            );
        if let Some(state) = choice {
            let mark = match state {
                Toggled::True => TICK,
                Toggled::Mixed => "M5 12H19",
                _ => "",
            };
            entry = entry.child(
                button(("check", i), format!("Select {name}"))
                    .role(Role::CheckBox)
                    .aria_toggled(state)
                    .size(px(18.))
                    .px_0()
                    .child(
                        row()
                            .size(px(15.))
                            .justify_center()
                            .rounded(px(4.))
                            .when(mark.is_empty(), |d| d.border_1().border_color(rgb(MUTED)))
                            .when(!mark.is_empty(), |d| {
                                d.bg(rgb(tick(along))).child(icon(mark, 14., BG))
                            }),
                    )
                    .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        s.select(i, true, e.modifiers().shift);
                        cx.notify();
                    })),
            );
        } else {
            let first = self.judged.advice[group.members[0]].id;
            let own = standing.verdict().is_none();
            let sign = if own { CODE } else { glyph(&self.disk[first]) };
            entry = entry.child(icon(sign, 18., MUTED));
        }
        entry = entry.child(
            col()
                .min_w_0()
                .flex_1()
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            line()
                                .text_ellipsis_middle()
                                .flex_1()
                                .font_weight(FontWeight::MEDIUM)
                                .child(name),
                        )
                        .child(line().flex_none().text_size(px(12.)).child(amount)),
                )
                .when(!path.is_empty(), |d| {
                    d.child(small().text_ellipsis_middle().child(path))
                })
                .child(
                    div()
                        .text_size(px(12.))
                        .whitespace_normal()
                        .text_color(rgb(SUB))
                        .child(why),
                )
                .when_some(tool, |d, command| {
                    d.child(
                        button(("command", i), format!("Copy command {command}"))
                            .h(px(21.))
                            .px_0()
                            .justify_start()
                            .text_color(rgb(GOLD))
                            .text_size(px(12.))
                            .child(icon(COPY, 13., GOLD))
                            .child(line().child(command))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.write_to_clipboard(ClipboardItem::new_string(command.into()));
                            })),
                    )
                }),
        );
        entry = if let Some(id) = item.id {
            entry.child(
                button(("explain", i), Why.info().0)
                    .px_0()
                    .w(px(18.))
                    .child(icon(INFO, 15., MUTED))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        cx.stop_propagation();
                        s.point(i);
                        s.explain(id, cx);
                        cx.notify();
                    })),
            )
        } else {
            entry.aria_expanded(open).cursor_pointer().child(icon(
                if open { DOWN } else { RIGHT },
                18.,
                SUB,
            ))
        };
        col()
            .w(px(width - 18.))
            .when(first, |d| {
                d.child(
                    row()
                        .mx(px(10.))
                        .gap(px(12.))
                        .h(px(if i == 0 { 28. } else { 38. }))
                        .child(
                            heading(standing.name(), standing.name())
                                .text_color(rgb(standing.color())),
                        )
                        .child(div().flex_1().h(px(1.)).bg(rgb(SEAM))),
                )
            })
            .child(entry)
    }

    fn item(&self, i: usize, width: f32, cx: &Context<Self>) -> Stateful<Div> {
        let page = self.query.page;
        let id = self.rows[i];
        let chosen = self.goes(id);
        let cursor = self.picked.cursor == Some(i);
        let selected = chosen || (!self.movable(id) && cursor);
        let disk = &self.disk;
        let mut entry = row()
            .id(("item", i))
            .group("item")
            .role(Role::ListBoxOption)
            .aria_selected(selected)
            .aria_position_in_set(i + 1)
            .aria_size_of_set(self.rows.len())
            .w_full()
            .h(px(if page == Generated {
                if width < 520. { 90. } else { 68. }
            } else if matches!(page, Group(_)) {
                65.
            } else {
                47.
            }))
            .gap(px(10.))
            .rounded(px(7.))
            .px(px(10.))
            .when(selected, |d| d.bg(rgb(0x26272b)))
            .border_1()
            .border_color(rgba(0))
            .when(cursor, |d| d.border_color(rgb(0x75767e)))
            .when(cursor && self.panel.is_none(), |d| {
                d.aria_active_descendant()
            })
            .hover(|s| s.bg(rgb(if selected { 0x333438 } else { 0x202124 })))
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                s.select(i, e.modifiers().platform, e.modifiers().shift);
                if e.click_count() >= 2 || !s.selectable() {
                    s.run(Open, w, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    if !s.goes(id) {
                        s.select(i, false, false);
                    }
                    s.point(i);
                    s.menu(ITEM, e.position, cx);
                }),
            );
        if page == Changes {
            let change = &self.changes[i];
            let by = change.by();
            let amount = format!(
                "{}{}",
                if by < 0 { "−" } else { "+" },
                bytes(by.unsigned_abs())
            );
            let path = place(&change.path);
            let name = change
                .path
                .file_name()
                .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
            let parent = place(change.path.parent().unwrap_or(&change.path));
            let note = if change.id.is_none() {
                "Gone".into()
            } else if self.compared.is_none() {
                "Added".into()
            } else if change.before == 0 {
                "New".into()
            } else {
                format!("{} to {}", bytes(change.before), bytes(change.after))
            };
            let name = change
                .what
                .name()
                .map_or(name.clone(), |what| format!("{what} · {name}"));
            let label = format!("{path}, {amount}, {note}");
            return entry
                .aria_label(label.clone())
                .tooltip(tip(label))
                .child(dot(change.kind))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            line()
                                .font_weight(FontWeight::MEDIUM)
                                .text_ellipsis_middle()
                                .child(name),
                        )
                        .child(
                            small()
                                .text_ellipsis_middle()
                                .child(format!("{note} · {parent}")),
                        ),
                )
                .child(
                    line()
                        .flex_none()
                        .text_color(rgb(if by < 0 { 0x67c7bf } else { GOLD }))
                        .child(amount),
                )
                .child(
                    div()
                        .w(px(15.))
                        .flex_none()
                        .when(change.id.is_some(), |d| d.child(icon(RIGHT, 13., MUTED))),
                );
        }
        if page == Skipped {
            let (path, why) = &disk.errors[id as usize];
            let name = place(path);
            return entry
                .aria_label(format!("{name}, {why}"))
                .child(icon(Skipped.icon(), 16., MUTED))
                .child(
                    col()
                        .min_w_0()
                        .child(line().child(name))
                        .child(small().child(why.clone())),
                );
        }
        let n = &disk[id];
        let path = disk.path(id);
        let parent = place(path.parent().unwrap_or(&path));
        let browse = matches!(page, Browse | Folder(_));
        let name = if page.mapped() {
            familiar(disk, id)
        } else {
            title(disk, id)
        };
        let last = age(n.changed);
        let shared = n.copied();
        let mut note = if n.incomplete() && self.status.partial {
            String::new()
        } else if n.ty == Type::Pending {
            "Waiting for access".into()
        } else if n.incomplete() {
            "Partly read".into()
        } else if n.ty == Type::Linked {
            "Counted elsewhere".into()
        } else if n.ty == Type::Offline {
            "In iCloud".into()
        } else if shared > 0 {
            format!("{} shared", bytes(shared))
        } else {
            String::new()
        };
        let mut size = bytes(n.bytes);
        if page == Duplicates {
            let copies = self.copies.groups[&id].len();
            note = format!("{copies} copies · {} each", bytes(n.length()));
            size = bytes(n.length() * (copies - 1) as u64);
        } else if matches!(page, Group(_)) {
            note = if self.newest == Some(id) {
                format!("Newest · {last}")
            } else {
                last.clone()
            };
        } else if matches!(page, Repos | Worktrees)
            && let Some(project) = disk.projects.get(&id)
            && project.generated_bytes > 0
        {
            note = format!("{} generated", bytes(project.generated_bytes));
        }
        let mut subtitle = if page == Duplicates {
            String::new()
        } else if name != title(disk, id) {
            place(&path)
        } else if browse {
            if n.dir() {
                if n.files() == 1 {
                    "1 file".into()
                } else {
                    format!("{} files", count(n.files()))
                }
            } else {
                n.kind.name().into()
            }
        } else {
            parent
        };
        let compare = matches!(page, Group(_));
        if !compare && !note.is_empty() {
            subtitle = if subtitle.is_empty() {
                note.clone()
            } else {
                format!("{note} · {subtitle}")
            };
        }
        let reason = if page == Generated {
            n.what.known().map(|known| known.name)
        } else {
            None
        };
        let project = self
            .advice(id)
            .filter(|_| matches!(page, Repos | Worktrees));
        let safe = self.map.safe.get(&id).copied().unwrap_or_default();
        let could = self.map.could.get(&id).copied().unwrap_or_default();
        let more =
            (safe > 0 && could > safe).then(|| format!("{} more could go", bytes(could - safe)));
        let amount = if let Some(a) = project {
            // The size is already right above this.
            let back = self.alone(id).filter(|_| !a.standing().stays());
            back.map(|n| format!("{} back", bytes(n)))
        } else if safe > 0 {
            Some(format!("{} safe", bytes(safe)))
        } else if could > 0 {
            Some(format!("{} could go", bytes(could)))
        } else {
            None
        };
        let share = n.bytes as f32 / self.sum.max(1) as f32;
        let percent = if n.bytes > 0 && share < 0.01 {
            "<1%".to_string()
        } else {
            format!("{:.0}%", share * 100.)
        };
        let spoken = format!(
            "{}, {size}, {subtitle}, changed {last}. {} {} {} {} {}",
            place(&path),
            reason.unwrap_or(""),
            if browse { &percent } else { "" },
            project.map_or("", |a| a.standing().name()),
            amount.as_deref().unwrap_or(""),
            more.as_deref().unwrap_or("")
        );
        if let Some(more) = more {
            subtitle = if width < 600. {
                more
            } else {
                format!("{more} · {subtitle}")
            };
        } else if (browse || matches!(page, Repos | Worktrees)) && width < 500. && !note.is_empty()
        {
            subtitle = note.clone();
        }
        if browse && width < 600. {
            subtitle = format!("{percent} · {subtitle}");
        }
        let glyph = if page == Duplicates { COPY } else { glyph(n) };
        let tint = if page.mapped() && n.kind != crate::kind::Kind::Other {
            n.kind.color()
        } else {
            SUB
        };
        if self.movable(id) {
            let check = button(("check", i), format!("Select {name}"))
                .role(Role::CheckBox)
                .aria_toggled(chosen.into())
                .size(px(20.))
                .px_0()
                .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    s.select(i, true, e.modifiers().shift);
                    cx.notify();
                }));
            entry = entry.child(if chosen {
                check.child(
                    div()
                        .rounded(px(4.))
                        .bg(rgb(tick(self.goes_with(id))))
                        .child(icon(TICK, 16., BG)),
                )
            } else if self.picked.ids.is_empty() {
                check
                    .relative()
                    .child(
                        div()
                            .group_hover("item", |d| d.opacity(0.))
                            .child(icon(glyph, 17., tint)),
                    )
                    .child(
                        div()
                            .absolute()
                            .size(px(15.))
                            .opacity(0.)
                            .group_hover("item", |d| d.opacity(1.))
                            .border_1()
                            .border_color(rgb(GOLD))
                            .rounded(px(4.)),
                    )
            } else {
                check.child(
                    div()
                        .size(px(15.))
                        .border_1()
                        .border_color(rgb(MUTED))
                        .rounded(px(4.)),
                )
            });
        } else {
            // As wide as the box that others have to select them.
            entry = entry.child(
                row()
                    .size(px(20.))
                    .flex_none()
                    .justify_center()
                    .child(icon(glyph, 17., tint)),
            );
        }
        entry = entry.aria_label(spoken.clone()).tooltip(tip(spoken));
        let content = col()
            .flex_1()
            .min_w_0()
            .child(
                line()
                    .text_ellipsis_middle()
                    .font_weight(FontWeight::MEDIUM)
                    .child(name),
            )
            .child(
                row()
                    .gap(px(6.))
                    .when_some(project, |d, a| {
                        let standing = a.standing();
                        d.child(
                            small()
                                .flex_none()
                                .text_color(rgb(standing.color()))
                                .child(standing.name()),
                        )
                    })
                    .child(small().text_ellipsis_middle().child(subtitle)),
            )
            .when(compare, |d| {
                d.child(
                    small()
                        .when(self.newest == Some(id), |d| d.text_color(rgb(GOLD)))
                        .child(note),
                )
            })
            .when_some(reason, |d, r| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(SUB))
                        .whitespace_normal()
                        .line_clamp(if width < 520. { 2 } else { 1 })
                        .child(r),
                )
            });
        entry
            .child(content)
            .when(browse && width >= 600., |d| {
                d.child(small().w(px(44.)).text_right().child(percent))
            })
            .when(
                (width >= 650. || self.query.sort == Sort::Last)
                    && !matches!(page, Group(_) | Duplicates),
                |d| d.child(small().child(last)),
            )
            .child(
                col()
                    .flex_none()
                    .items_end()
                    .when(width >= 500., |d| {
                        d.w(px(if page.mapped() || project.is_some() {
                            111.
                        } else {
                            75.
                        }))
                    })
                    .child(line().font_weight(FontWeight::MEDIUM).child(size))
                    .when_some(amount, |d, amount| {
                        d.child(
                            small()
                                .when(safe > 0, |d| d.text_color(rgb(Verdict::Safe.color())))
                                .child(amount),
                        )
                    }),
            )
            .when(n.dir() || page == Duplicates, |d| {
                d.child(
                    button(
                        ("open", i),
                        if page == Duplicates {
                            "Compare copies"
                        } else {
                            "Open folder"
                        },
                    )
                    .w(px(15.))
                    .px_0()
                    .child(icon(RIGHT, 13., MUTED))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.select(i, false, false);
                        s.run(Open, w, cx)
                    })),
                )
            })
            .when(!n.dir() && page != Duplicates, |d| {
                d.child(div().w(px(15.)).flex_none())
            })
    }

    fn empty(&self, cx: &Context<Self>) -> Div {
        let page = self.query.page;
        let (label, cmd) = if self.work.is_some()
            || self.waiting && self.disk.is_empty() && self.failure.is_none()
        {
            ("", None)
        } else if self.failure.is_some() {
            ("Couldn’t finish the scan", Some(Rescan))
        } else if self.status.partial {
            ("Scanning…", Some(Stop))
        } else if self.query.filtered() {
            ("No matches", Some(Reset))
        } else {
            match page {
                Category(k) if self.disk.small[k as usize].0 > 0 => {
                    ("All files here are under 1 MB", Some(Go(Browse)))
                }
                Cleanup if self.status.judging => ("Checking what can go…", None),
                Cleanup | Generated => ("Nothing to clean up", None),
                Changes => ("No changes found", None),
                Duplicates if self.status.search.is_some() => ("Comparing files…", None),
                Duplicates if self.copies.min == 0 => ("Check for duplicates", Some(Recheck)),
                Duplicates if self.copies.stopped => ("Check stopped", Some(Recheck)),
                Duplicates => ("No duplicates found", Some(Recheck)),
                Repos => ("No repositories found", None),
                Worktrees => ("No worktrees found", None),
                Large => ("No large files found", None),
                Skipped => ("No folders skipped", None),
                _ if self.disk.is_empty() => ("No folders to show", Some(Choose)),
                _ => ("No items to show", None),
            }
        };
        col()
            .flex_1()
            .min_h_0()
            .justify_center()
            .items_center()
            .gap(px(8.))
            .overflow_hidden()
            .child(
                heading("empty", label)
                    .text_color(rgb(SUB))
                    .text_size(px(15.)),
            )
            .when(!self.waiting && self.status.partial, |d| {
                let items = self
                    .status
                    .scan
                    .as_ref()
                    .map_or(0, |(p, _)| p.items.load(Relaxed));
                d.child(small().child(format!("{} items checked", count(items))))
            })
            .when_some(self.failure.as_ref(), |d, e| {
                d.child(small().max_w_full().child(e.clone()))
            })
            .when_some(cmd, |d, c| {
                d.child(action(c, cx).text_color(rgb(GOLD)).child(c.info().0))
            })
    }

    fn footer(&self, width: f32, cx: &Context<Self>) -> Div {
        let mut bar = row()
            .h(px(41.))
            .flex_none()
            .px(px(11.))
            .gap(px(4.))
            .border_t_1()
            .border_color(rgb(SEAM))
            .text_size(px(12.));
        let picked = self.picked.count;
        if picked > 0 {
            let amount = recovery(self.picked.bytes, self.picked.back);
            let summary = format!("{} selected · {amount}", count(picked as u64));
            bar = bar
                .child(action(Clear, cx).px(px(4.)).child(icon(CROSS, 14., SUB)))
                .child(
                    line()
                        .id("selection")
                        .role(Role::Status)
                        .aria_label(summary.clone())
                        .flex_1()
                        .child(summary),
                );
            if self.available(Review) && self.query.page != Cleanup {
                bar = bar.child(
                    action(Review, cx)
                        .text_color(rgb(GOLD))
                        .child(icon(BUILD, 16., GOLD))
                        .when(width > 530., |d| d.child("Generated files")),
                );
            }
            return bar
                .when(self.available(Stop), |d| {
                    d.child(action(Stop, cx).text_color(rgb(GOLD)).child("Stop"))
                })
                .child(menu("Selection actions", ITEM, cx).child(icon(MORE, 17., SUB)))
                .when(width > 440. && self.available(Reveal), |d| {
                    d.child(
                        action(Reveal, cx)
                            .child(icon(SEARCH, 15., SUB))
                            .when(width > 490., |d| d.child("Finder")),
                    )
                })
                .when(self.available(Trash), |d| {
                    d.child(
                        action(Trash, cx)
                            .bg(rgb(0x382525))
                            .text_color(rgb(RED))
                            .child(icon(BIN, 15., RED))
                            .child("Trash…"),
                    )
                });
        }
        if let Some(receipt) = &self.receipt {
            return bar
                .h(px(if width < 570. { 62. } else { 46. }))
                .child(
                    div()
                        .id("receipt")
                        .role(Role::Status)
                        .aria_label(receipt.message.clone())
                        .min_w_0()
                        .whitespace_normal()
                        .flex_1()
                        .child(receipt.message.clone()),
                )
                .when(receipt.undo.is_some(), |d| {
                    d.child(action(Undo, cx).text_color(rgb(GOLD)).child("Undo"))
                })
                .child(action(Dismiss, cx).child(icon(CROSS, 14., SUB)));
        }
        let status = if let Some(e) = &self.failure {
            e.clone()
        } else if let Some((p, _)) = &self.status.scan {
            format!(
                "{} · {} items",
                if self.status.partial {
                    "Scanning"
                } else {
                    "Refreshing"
                },
                count(p.items.load(Relaxed))
            )
        } else if self.status.updating {
            "Checking for changes…".into()
        } else if let Some((p, n)) = &self.status.search {
            format!(
                "Comparing {} of {} files",
                count(p.checked.load(Relaxed)),
                count(*n)
            )
        } else if self.disk.stopped {
            "Scan stopped".into()
        } else if self.disk.stalled > 0 {
            format!("{} waiting for access", self.disk.stalled)
        } else if self.query.page == Duplicates && self.copies.failed > 0 {
            format!("{} files couldn’t be compared", self.copies.failed)
        } else if let Category(k) = self.query.page
            && self.disk.small[k as usize].0 > 0
        {
            format!(
                "{} smaller files not listed",
                count(self.disk.small[k as usize].0)
            )
        } else if self.query.page == Overview && !self.query.filtered() {
            format!("{} files", count(self.disk.files))
        } else if self.rows.len() == 1 {
            "1 item".into()
        } else {
            format!("{} items", count(self.rows.len() as u64))
        };
        bar = bar
            .when(self.query.page != Cleanup && self.available(All), |d| {
                d.child(action(All, cx).text_color(rgb(SUB)).child("Select all"))
            })
            .child(
                small()
                    .id("status")
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .tooltip(tip(status.clone()))
                    .flex_1()
                    .pl(px(5.))
                    .child(status),
            )
            .when(self.available(Stop), |d| {
                d.child(action(Stop, cx).text_color(rgb(GOLD)).child("Stop"))
            })
            .when(self.failure.is_some(), |d| {
                d.child(action(Rescan, cx).text_color(rgb(GOLD)).child("Retry"))
            });
        if !self.disk.errors.is_empty() && self.query.page != Skipped {
            bar = bar.child(
                action(Go(Skipped), cx)
                    .text_color(rgb(SUB))
                    .child(icon(Skipped.icon(), 14., MUTED))
                    .child(format!("{} skipped", self.disk.errors.len())),
            );
        }
        bar
    }
}

impl Render for Strata {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_live(w);
        let size = w.viewport_size();
        let full = f32::from(size.width);
        let rail = full >= 700.;
        let side = if rail {
            (full * 0.22).clamp(166., 205.)
        } else {
            0.
        };
        let inspector = self.inspector(size.width);
        let width = full - side - if inspector { 355. } else { 0. };
        let short = size.height < px(470.);
        let mut body = col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(div().id("toolbar").child(self.header(rail, width, cx)));
        let mapped = self.query.page.mapped() && !self.disk.is_empty() && !self.query.filtered();
        if !mapped && (!self.disk.is_empty() || self.query.page == Skipped) {
            body = body.child(self.tools(width, cx).id("tools"));
        }
        if self.query.page == Changes && self.compared.is_none() && self.work.is_none() {
            let note = match self.query.period {
                1 => "No earlier scan. Showing what was made in the last day.",
                7 => "No earlier scan. Showing what was made this week.",
                _ => "No earlier scan. Showing what was made this month.",
            };
            body = body.child(
                small()
                    .id("dates")
                    .role(Role::Status)
                    .aria_label(note)
                    .px(px(18.))
                    .pb(px(6.))
                    .child(note),
            );
        }
        if self.query.days > 0 || self.query.min > 0 {
            body = body.child(
                row().h(px(32.)).flex_none().pl(px(12.)).children(
                    FILTERS
                        .iter()
                        .copied()
                        .filter(|&c| self.checked(c))
                        .map(|c| {
                            action(c, cx)
                                .text_size(px(12.))
                                .text_color(rgb(GOLD))
                                .child(c.info().0)
                                .child(icon(CROSS, 12., GOLD))
                        }),
                ),
            );
        }
        if mapped
            && self.rows.is_empty()
            && self.work.is_some()
            && self.scroll.list.item_count() > 1
        {
            body = body.child(self.empty(cx));
        } else if mapped {
            let list_state = &self.scroll.list;
            let count = self.rows.len() + 1;
            if list_state.item_count() != count {
                let top = list_state.logical_scroll_top();
                list_state.reset_with_uniform_height(count, px(47.));
                list_state.scroll_to(top);
            }
            body = body.child(
                list(
                    list_state.clone(),
                    cx.processor(move |s, i: usize, w, cx| {
                        if i > 0 {
                            return div()
                                .mx(px(9.))
                                .child(s.item(i - 1, width, cx))
                                .into_any_element();
                        }
                        let height = (f32::from(size.height) * 0.33).clamp(118., 340.);
                        if s.query.page == Overview {
                            return s
                                .overview(width, height, rail, short, w, cx)
                                .into_any_element();
                        }
                        col()
                            .w(px(width))
                            .child(s.tools(width, cx).id("tools"))
                            .when(!s.rows.is_empty(), |d| {
                                d.child(div().mx(px(18.)).mb(px(8.)).child(s.map(
                                    width - 36.,
                                    height,
                                    w,
                                    cx,
                                )))
                            })
                            .when(s.rows.is_empty(), |d| {
                                d.child(div().h(px(120.)).child(s.empty(cx)))
                            })
                            .into_any_element()
                    }),
                )
                .flex_1()
                .min_h_0(),
            );
        } else if self.item_count() == 0 {
            body = body.child(self.empty(cx).id("notice"));
        } else if self.query.page == Cleanup {
            body = body.child(
                list(
                    self.scroll.list.clone(),
                    cx.processor(move |s, i, _, cx| s.suggestion(i, width, cx).into_any_element()),
                )
                .flex_1()
                .min_h_0()
                .mx(px(9.)),
            );
        } else {
            let list = uniform_list(
                "items",
                self.rows.len(),
                cx.processor(move |s, r: std::ops::Range<usize>, _, cx| {
                    r.map(|i| s.item(i, width, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll.uniform)
            .min_h_0()
            .flex_1()
            .mx(px(9.));
            body = body.child(list);
        }
        row()
            .relative()
            .size_full()
            .bg(rgb(BG))
            .font_family(".SystemUIFont")
            .text_size(px(13.))
            .text_color(rgb(TEXT))
            .whitespace_nowrap()
            .track_focus(self.focus.as_ref().unwrap())
            .key_context(if self.typing() { "Typing" } else { "List" })
            .on_action(cx.listener(|s, c: &Cmd, w, cx| s.run(*c, w, cx)))
            .on_action(cx.listener(|s, c: &MoveCaret, _, cx| s.type_text(|f| f.step(c), cx)))
            .on_action(cx.listener(|s, c: &Erase, _, cx| s.type_text(|f| f.erase(c), cx)))
            .when(rail, |d| d.child(self.sidebar(side, cx)))
            .child(
                body.when(!self.disk.is_empty() || !self.disk.errors.is_empty(), |d| {
                    d.child(self.footer(width, cx).id("footer"))
                }),
            )
            .when(inspector, |d| d.child(self.details(size, cx)))
            .when(!inspector, |d| d.children(self.overlay(size, cx)))
    }
}

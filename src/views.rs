//! A single list, with controls that stay in place when a scan starts or ends.
use crate::{
    advice::{Verdict, installs},
    app::{
        Page::{self, *},
        Sort, Strata,
    },
    commands::{Cmd::*, *},
    field::{Erase, MoveCaret},
    index::{DATA, Type},
    kind::KINDS,
    text::{age, bytes, count, place, when},
    ui::*,
};
use gpui::{prelude::*, *};
use std::{cmp::Reverse, path::Path, sync::atomic::Ordering::Relaxed};

fn recovery(size: u64, back: Option<u64>) -> String {
    back.map_or_else(
        || format!("{} on disk", bytes(size)),
        |n| format!("{} back", bytes(n)),
    )
}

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

impl Strata {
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
            let total = match p {
                Cleanup => self.review.unwrap_or_default(),
                Duplicates => self.copies.extra,
                _ => 0,
            };
            let review = matches!(p, Cleanup | Duplicates);
            let mut text = col().flex_1().gap(px(2.)).child(line().child(label));
            let mut spoken = label.to_owned();
            if review && !self.disk.is_empty() {
                let amount = if total > 0 {
                    format!(
                        "{} {}",
                        bytes(total),
                        if p == Cleanup { "safe" } else { "in copies" }
                    )
                } else if self.status.partial {
                    "Scanning…".into()
                } else if p == Duplicates && self.status.search.is_some()
                    || p == Cleanup && self.status.judging
                {
                    "Checking…".into()
                } else if p == Duplicates && self.copies.min == 0 {
                    "Not checked".into()
                } else {
                    "None found".into()
                };
                spoken.push_str(&format!(", {amount}"));
                text = text.child(small().text_size(px(11.5)).child(amount));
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

    fn chart(&self, width: f32, rail: bool, short: bool, cx: &Context<Self>) -> Div {
        let disk = &self.disk;
        let total = disk.total();
        let mut kinds = KINDS;
        kinds.sort_by_key(|&k| Reverse(disk.totals[k as usize]));
        let all = kinds.map(|k| Go(Category(k)));
        let mut chart = row()
            .w_full()
            .h(px(if short { 20. } else { 30. }))
            .overflow_hidden();
        let mut legend = row().w_full().gap(px(10.));
        let mut room = width - 140.;
        for k in kinds {
            let n = disk.totals[k as usize];
            if n == 0 {
                continue;
            }
            let label = format!("{}  {}", k.name(), bytes(n));
            let part = button(("bar", k as usize), label.clone())
                .on_click(cx.listener(move |s, _, w, cx| s.run(Go(Category(k)), w, cx)))
                .tooltip(tip(label))
                .h_full()
                .px_0()
                .flex_shrink(1.)
                .w(relative(n as f32 / total as f32))
                .pr(px(2.))
                .overflow_hidden()
                .rounded_none()
                .child(spectrum(k.color(), true));
            chart = chart.child(part);
            room -= k.name().len() as f32 * 6.3 + if width > 475. { 75. } else { 30. };
            if room > 0. {
                legend = legend.child(
                    action(Go(Category(k)), cx)
                        .px_0()
                        .text_size(px(12.))
                        .text_color(rgb(SUB))
                        .child(dot(k))
                        .child(k.name())
                        .when(width > 475., |d| d.child(small().child(bytes(n)))),
                );
            }
        }
        legend = legend.child(div().flex_1()).child(
            menu("All categories", all, cx)
                .px_0()
                .text_size(px(12.))
                .text_color(rgb(SUB))
                .child("Categories")
                .child(icon(DOWN, 12., MUTED)),
        );
        let amount = format!("{} in files", bytes(total));
        let mut summary = row()
            .gap(px(6.))
            .h(px(37.))
            .child(
                heading("total", bytes(total))
                    .aria_label(amount)
                    .text_size(px(if short { 21. } else { 27. })),
            )
            .child(small().pt(px(6.)).child("in files"))
            .child(div().flex_1());
        if let Some((capacity, free)) = disk.capacity {
            let note = format!("{} free of {}", bytes(free), bytes(capacity));
            summary = summary.child(
                small()
                    .id("free")
                    .role(Role::Label)
                    .aria_value(note.clone())
                    .child(note),
            );
        }
        if disk.startup_used().is_some() {
            summary = summary.child(action(Usage, cx).px_0().child(icon(INFO, 15., MUTED)));
        }
        col()
            .flex_none()
            .px(px(18.))
            .gap(px(if short { 3. } else { 7. }))
            .pt(px(if short { 0. } else { 5. }))
            .pb(px(9.))
            .child(summary)
            .child(chart)
            .child(legend)
            .when(!rail, |d| {
                d.child(
                    row()
                        .gap(px(12.))
                        .child(
                            action(Go(Cleanup), cx)
                                .px_0()
                                .text_color(rgb(GOLD))
                                .child(icon(Cleanup.icon(), 15., GOLD))
                                .child("Cleanup")
                                .when_some(self.review, |d, n| d.child(bytes(n))),
                        )
                        .child(
                            action(Go(Duplicates), cx)
                                .px_0()
                                .child(icon(COPY, 14., SUB))
                                .child("Duplicates"),
                        ),
                )
            })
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
                if self.available(Safe) {
                    bar = bar.child(
                        action(Safe, cx)
                            .text_color(rgb(GOLD))
                            .bg(rgb(0x433527))
                            .child(Safe.info().0),
                    );
                }
                if self.status.judging && self.review.is_none() && !self.rows.is_empty() {
                    "Checking what comes back…".into()
                } else if self.available(Safe) {
                    self.review
                        .filter(|_| !self.query.filtered())
                        .map_or_else(String::new, |n| {
                            format!("{} back after emptying the Trash", bytes(n))
                        })
                } else if !self.rows.is_empty() {
                    "Nothing marked safe".into()
                } else {
                    String::new()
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

    fn suggestion(&self, i: usize, width: f32, cx: &Context<Self>) -> Div {
        let lines = &self.cleanup.visible;
        let item = lines[i];
        let group = &self.cleanup.groups[item.group];
        let verdict = group.verdict;
        let first = i == 0 || self.cleanup.groups[lines[i - 1].group].verdict != verdict;
        let child = item.id.is_some() && group.count > 1 && verdict != Verdict::OnlyCopy;
        let open = self.expanded(group);
        let cursor = self.picked.cursor == Some(i);
        let (name, path, why, size, back, tool, choice) = if let Some(id) = item.id {
            let Some(a) = self.advice(id) else {
                return div();
            };
            let node = &self.disk[id];
            let path = self.disk.path(id);
            let name = node
                .what
                .name()
                .or_else(|| installs(&path).then_some("Installer"));
            let name = if child || node.what.checkout() {
                title(&self.disk, id)
            } else {
                name.map_or_else(|| title(&self.disk, id), str::to_owned)
            };
            (
                name,
                place(&path),
                &a.why,
                node.bytes,
                self.alone(id),
                a.tool,
                self.movable(id)
                    .then(|| self.picked.ids.contains(&id).into()),
            )
        } else {
            (
                format!("{} · {}", group.name, count(group.count as u64)),
                String::new(),
                &group.why,
                group.bytes,
                group.frees,
                None,
                self.group_choice(group),
            )
        };
        let amount = recovery(size, back);
        let spoken = format!("{}, {name}, {path}. {why} {amount}", verdict.name());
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
            .when(cursor, |d| {
                d.aria_active_descendant().border_color(rgb(0x75767e))
            })
            .rounded(px(7.))
            .gap(px(9.))
            .py(px(7.))
            .pr(px(9.))
            .pl(px(if child { 29. } else { 9. }))
            .when(selected, |d| d.bg(rgb(0x292a2e)))
            .hover(|s| s.bg(rgb(if selected { 0x333438 } else { 0x202124 })))
            .tooltip(tip(spoken))
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                s.editing = false;
                if item.id.is_none() {
                    s.disclose(i, !open);
                } else if e.click_count() >= 2 {
                    s.picked.cursor = Some(i);
                    s.run(Open, w, cx);
                } else if choice.is_none() {
                    s.picked.cursor = Some(i);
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
                        && !s.picked.ids.contains(&id)
                    {
                        s.select(i, false, false);
                    }
                    s.picked.cursor = Some(i);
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
                                d.bg(rgb(GOLD)).child(icon(mark, 14., BG))
                            }),
                    )
                    .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        s.select(i, true, e.modifiers().shift);
                        cx.notify();
                    })),
            );
        } else {
            entry = entry.child(icon(CODE, 18., MUTED));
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
                        .child(why.clone()),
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
                        s.picked.cursor = Some(i);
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
                            heading(verdict.name(), verdict.name())
                                .text_color(rgb(verdict.color())),
                        )
                        .child(div().flex_1().h(px(1.)).bg(rgb(SEAM))),
                )
            })
            .child(entry)
    }

    fn item(&self, i: usize, width: f32, cx: &Context<Self>) -> Stateful<Div> {
        let page = self.query.page;
        let id = self.rows[i];
        let chosen = self.picked.ids.contains(&id);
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
            .when(selected, |d| d.bg(rgb(0x292a2e)))
            .when(cursor, |d| d.border_1().border_color(rgb(0x75767e)))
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
                    if !s.picked.ids.contains(&id) {
                        s.select(i, false, false);
                    }
                    s.picked.cursor = Some(i);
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
        let name = title(disk, id);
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
        } else if matches!(page, Folder(_) | Browse) {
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
            if !subtitle.is_empty() {
                note.push_str(" · ")
            }
            subtitle = note.clone() + &subtitle;
        }
        let reason = if page == Generated {
            n.what.known().map(|known| known.name)
        } else {
            None
        };
        let spoken = format!(
            "{}, {size}, {subtitle}, changed {last}. {}",
            place(&path),
            reason.unwrap_or("")
        );

        let glyph = if page == Duplicates {
            COPY
        } else if n.what.checkout() {
            CODE
        } else if n.dir() {
            FOLDER
        } else {
            FILE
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
                        .bg(rgb(GOLD))
                        .child(icon(TICK, 16., BG)),
                )
            } else if self.picked.ids.is_empty() {
                check
                    .relative()
                    .child(
                        div()
                            .group_hover("item", |d| d.opacity(0.))
                            .child(icon(glyph, 17., SUB)),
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
                    .child(icon(glyph, 17., SUB)),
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
            .child(small().text_ellipsis_middle().child(subtitle))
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
            .when(
                (width >= 650. || self.query.sort == Sort::Last)
                    && !matches!(page, Group(_) | Duplicates),
                |d| d.child(small().child(last)),
            )
            .child(
                line()
                    .flex_none()
                    .w(px(75.))
                    .text_right()
                    .font_weight(FontWeight::MEDIUM)
                    .child(size),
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
        let picked = self.picked.ids.len();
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
        if self.query.page == Overview && !self.disk.is_empty() {
            body = body.child(self.chart(width, rail, short, cx));
        }
        if !self.disk.is_empty() || self.query.page == Skipped {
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
        if self.item_count() == 0 {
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

//! Split the longer edge near half the bytes, keeping large neighbours together.
use super::*;
use crate::{
    app::remap,
    index::{Index, Listing},
    kind::{KINDS, Kind},
};
use std::{cmp::Reverse, collections::HashMap};

#[derive(Default)]
pub(crate) struct Map {
    tiles: Vec<Tile>,
    pub safe: HashMap<u32, u64>,
    pub could: HashMap<u32, u64>,
}

struct Tile {
    /// `None` for everything that is too small for a tile of its own.
    id: Option<u32>,
    bytes: u64,
    kind: Kind,
    inside: Vec<Tile>,
}

impl Tile {
    fn follow(tiles: &mut Vec<Self>, now: &impl Fn(u32) -> Option<u32>) {
        tiles.retain_mut(|tile| {
            Self::follow(&mut tile.inside, now);
            tile.id.as_mut().is_none_or(|id| remap(id, now))
        });
    }
}

impl Map {
    // Keep only a byte per node. Each level on the way down needs one set of totals.
    pub fn kinds(disk: &Index) -> Vec<Kind> {
        fn tally(disk: &Index, id: u32, kinds: &mut [Kind]) -> [u64; KINDS.len()] {
            let node = &disk[id];
            let mut totals = [0; KINDS.len()];
            for child in node.children() {
                let n = &disk[child];
                if n.dir() {
                    let inner = tally(disk, child, kinds);
                    if n.plain() {
                        for (total, part) in totals.iter_mut().zip(inner) {
                            *total += part;
                        }
                        continue;
                    }
                }
                totals[n.kind as usize] += n.bytes;
            }
            if node.plain() && node.bytes > 0 {
                kinds[id as usize] = KINDS
                    .into_iter()
                    .find(|&k| totals[k as usize] >= node.bytes.div_ceil(2))
                    .unwrap_or(Kind::Other);
            }
            totals
        }
        let mut kinds: Vec<_> = disk.nodes.iter().map(|n| n.kind).collect();
        for &root in &disk.roots {
            tally(disk, root, &mut kinds);
        }
        kinds
    }

    pub fn new(disk: &Listing, kinds: &[Kind], rows: &[u32], total: u64) -> Self {
        let mut tiles = Self::largest(disk, kinds, rows.to_vec(), total);
        // A disk is often almost entirely Users, then one home folder.
        if let Some(tile) = tiles.first_mut()
            && let Some(mut id) = tile.id
            && tile.bytes > total / 2
        {
            while disk[id].dir() && disk[id].what.name().is_none() {
                let mut children = disk[id]
                    .children()
                    .filter(|&child| disk[child].ty != Type::Small && disk[child].bytes > 0)
                    .peekable();
                let Some(first) = children.next() else { break };
                if children.peek().is_some() {
                    let children = std::iter::once(first).chain(children).collect();
                    tile.inside = Self::largest(disk, kinds, children, tile.bytes);
                    break;
                }
                id = first;
            }
        }
        Self {
            tiles,
            ..Default::default()
        }
    }

    /// The same with everything where it is now, until there is a new one.
    pub fn follow(&mut self, now: &impl Fn(u32) -> Option<u32>) {
        Tile::follow(&mut self.tiles, now);
        for back in [&mut self.safe, &mut self.could] {
            let known = std::mem::take(back).into_iter();
            *back = known.filter_map(|(id, n)| Some((now(id)?, n))).collect();
        }
    }

    fn largest(disk: &Listing, kinds: &[Kind], mut largest: Vec<u32>, total: u64) -> Vec<Tile> {
        // Smaller neighbours share a tile. Keep the map independent of the table sort.
        if largest.len() > 24 {
            largest.select_nth_unstable_by_key(24, |&id| disk[id].rank());
            largest.truncate(24);
        }
        largest.sort_unstable_by_key(|&id| disk[id].rank());
        let mut tiles = vec![];
        let mut rest = total;
        for id in largest {
            let n = disk[id].bytes;
            if n == 0 || n < total / 160 {
                break;
            }
            tiles.push(Tile {
                id: Some(id),
                bytes: n,
                // Small files are only read when someone opens their folder.
                kind: *kinds.get(id as usize).unwrap_or(&disk[id].kind),
                inside: vec![],
            });
            rest = rest.saturating_sub(n);
        }
        if rest > 0 {
            tiles.push(Tile {
                id: None,
                bytes: rest,
                kind: Kind::Other,
                inside: vec![],
            });
        }
        tiles
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

fn layout<'a>(tiles: &'a [Tile], area: Rect, draw: &mut impl FnMut(&'a Tile, Rect)) {
    if let [tile] = tiles {
        return draw(tile, area);
    }
    if tiles.is_empty() {
        return;
    }
    let total = tiles.iter().map(|tile| tile.bytes).sum::<u64>();
    let mut part = tiles[0].bytes;
    let mut i = 1;
    while i + 1 < tiles.len() && part + tiles[i].bytes / 2 < total / 2 {
        part += tiles[i].bytes;
        i += 1;
    }
    let ratio = part as f32 / total as f32;
    let (a, b) = if area.w >= area.h {
        let w = (area.w * ratio).round();
        (
            Rect { w, ..area },
            Rect {
                x: area.x + w,
                w: area.w - w,
                ..area
            },
        )
    } else {
        let h = (area.h * ratio).round();
        (
            Rect { h, ..area },
            Rect {
                y: area.y + h,
                h: area.h - h,
                ..area
            },
        )
    };
    layout(&tiles[..i], a, draw);
    layout(&tiles[i..], b, draw);
}

fn fits(w: &Window, text: &str, size: f32, width: f32) -> bool {
    let mut font = w.text_style().font();
    font.weight = FontWeight::MEDIUM;
    let run = TextRun {
        len: text.len(),
        font,
        ..Default::default()
    };
    w.text_system()
        .shape_line(text.to_owned().into(), px(size), &[run], None)
        .width()
        <= px(width - 1.)
}

// GPUI can break a word to fit a narrow cell. Show only complete names.
fn fit(w: &Window, text: &str, size: f32, width: f32, rows: usize) -> Vec<String> {
    if fits(w, text, size, width) {
        return vec![text.to_owned()];
    }
    let mut lines = vec![];
    let mut line = String::new();
    for word in text.split_whitespace() {
        let next = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if fits(w, &next, size, width) {
            line = next;
        } else if lines.len() + 1 >= rows.min(3) || !fits(w, word, size, width) {
            return vec![];
        } else {
            lines.push(line);
            line = word.to_owned();
        }
    }
    lines.push(line);
    lines
}

impl Strata {
    fn chart(&self, width: f32, rail: bool, short: bool, cx: &Context<Self>) -> Div {
        let disk = &self.disk;
        let total = disk.total();
        let mut kinds = KINDS;
        kinds.sort_by_key(|&k| Reverse(disk.totals[k as usize]));
        let all = kinds.map(|k| Go(Category(k)));
        let mut chart = row()
            .w_full()
            .h(px(if short { 15. } else { 20. }))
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
        col()
            .flex_none()
            .px(px(18.))
            .gap(px(if short { 3. } else { 5. }))
            .pb(px(6.))
            .child(self.capacity(width, cx))
            .child(chart)
            .child(legend)
            .when(!rail, |d| {
                d.child(
                    action(Go(Duplicates), cx)
                        .justify_start()
                        .px_0()
                        .h(px(21.))
                        .text_size(px(12.))
                        .text_color(rgb(SUB))
                        .child(icon(COPY, 14., SUB))
                        .child("Duplicates")
                        .when(self.copies.extra > 0, |d| {
                            d.child(
                                small().child(format!("{} in copies", bytes(self.copies.extra))),
                            )
                        })
                        .child(icon(RIGHT, 12., MUTED)),
                )
            })
    }

    fn capacity(&self, width: f32, cx: &Context<Self>) -> Div {
        let disk = &self.disk;
        let total = disk.total();
        let (headline, caption) = disk.capacity.map_or_else(
            || (format!("{} in files", bytes(total)), self.source()),
            |(capacity, free)| {
                (
                    format!("{} free", bytes(free)),
                    format!("{} in files · {} total", bytes(total), bytes(capacity)),
                )
            },
        );
        let offer = self.offer();
        let action_name: String = match offer {
            Some(o) if o.safe => "Review safe items".into(),
            Some(_) => "Review cleanup".into(),
            None if self.status.partial => "Scanning…".into(),
            None if self.status.judging => "Checking what can go…".into(),
            None if self
                .judged
                .advice
                .iter()
                .all(|a| a.id == crate::index::GONE) =>
            {
                "Nothing to clean up".into()
            }
            None => "Review cleanup".into(),
        };
        row()
            .h(px(57.))
            .gap(px(8.))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        row()
                            .gap(px(7.))
                            .child(heading("total", headline).text_size(px(if width < 490. {
                                21.
                            } else {
                                26.
                            })))
                            .when(disk.startup_used().is_some(), |d| {
                                d.child(action(Usage, cx).px_0().child(icon(INFO, 15., MUTED)))
                            }),
                    )
                    .child(
                        small()
                            .id("free")
                            .role(Role::Label)
                            .aria_label(caption.clone())
                            .child(caption),
                    ),
            )
            .child(
                col()
                    .items_end()
                    .gap(px(3.))
                    .child(
                        button(
                            "review",
                            offer.map_or_else(
                                || action_name.clone(),
                                |o| {
                                    format!(
                                        "{action_name}, {} after emptying the Trash",
                                        o.caption()
                                    )
                                },
                            ),
                        )
                        .px_0()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            row()
                                .h_full()
                                .px(px(10.))
                                .rounded(px(6.))
                                .when(offer.is_some(), |d| d.bg(rgb(GOLD)).text_color(rgb(BG)))
                                .when(offer.is_none(), |d| d.text_color(rgb(SUB)))
                                .child(action_name),
                        )
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.run(Go(Cleanup), w, cx);
                            s.review_safe = offer.is_some_and(|o| o.safe);
                        })),
                    )
                    .child(small().when_some(offer, |d, o| {
                        if o.safe {
                            d.text_color(rgb(Verdict::Safe.color()))
                                .child(format!("{} back", bytes(o.amount)))
                        } else {
                            d.text_color(rgb(SUB)).child(o.caption())
                        }
                    })),
            )
    }

    fn highlights(&self, wide: bool, cx: &Context<Self>) -> Div {
        let mut notes = col().min_w_0().flex_1();
        let groups = self
            .cleanup
            .groups
            .iter()
            .filter(|g| matches!(g.verdict, Verdict::Unknown | Verdict::Check));
        let head = |name: &'static str, page: Page| {
            button(name, name)
                .px_0()
                .justify_start()
                .child(line().font_weight(FontWeight::SEMIBOLD).child(name))
                .child(icon(RIGHT, 13., MUTED))
                .on_click(cx.listener(move |s, _, w, cx| s.run(Go(page), w, cx)))
        };
        let reviewing = self.offer().is_some_and(|o| !o.safe);
        let title = if reviewing {
            "Cleanup options"
        } else {
            "Other cleanup options"
        };
        let safe = self.review.filter(|&n| reviewing && n > 0);
        let mut other = col().gap(px(1.)).child(
            row()
                .justify_between()
                .child(head(title, Cleanup))
                .when_some(safe, |d, n| {
                    d.child(
                        small()
                            .text_color(rgb(Verdict::Safe.color()))
                            .child(format!("{} safe", bytes(n))),
                    )
                }),
        );
        let mut groups = groups.peekable();
        let any = groups.peek().is_some();
        for (i, g) in groups.take(if wide { 5 } else { 3 }).enumerate() {
            let name = if g.count > 1 {
                format!("{} · {}", g.name, g.count)
            } else {
                g.name.clone()
            };
            let standing = g.standing();
            let amount = standing.amount(g.bytes, g.frees);
            let verdict = g.verdict;
            let sort = g.sort.clone();
            let label = format!("{name}, {}, {amount}", standing.name());
            other = other.child(
                button(("group", i), label.clone())
                    .tooltip(tip(label))
                    .gap(px(7.))
                    .px_0()
                    .text_size(px(12.))
                    .h(px(25.))
                    .child(line().flex_1().child(name))
                    .child(
                        line()
                            .flex_none()
                            .text_color(rgb(standing.color()))
                            .child(standing.name()),
                    )
                    .child(line().w(px(99.)).flex_none().text_right().child(amount))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.run(Go(Cleanup), w, cx);
                        s.show_group = Some((verdict, sort.clone()));
                    })),
            );
        }
        if any {
            notes = notes.child(other);
        } else if (self.status.partial || self.status.judging) && self.cleanup.groups.is_empty() {
            notes = notes.child(col().h(px(if wide { 158. } else { 106. })).child(
                small().pt(px(8.)).child(if self.status.partial {
                    "Reading folders…"
                } else {
                    "Looking for cleanup options…"
                }),
            ));
        }
        let dates = self.since.map_or_else(
            || "New large files this week".to_owned(),
            |time| format!("Since {}", when(time)),
        );
        if !self.recent.is_empty() {
            notes = notes.child(
                col()
                    .mt(px(8.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(head("Changes", Changes))
                            .child(small().child(dates)),
                    )
                    .children(
                        self.recent
                            .iter()
                            .take(if wide { 3 } else { 1 })
                            .enumerate()
                            .map(|(i, change)| {
                                let path = place(&change.path);
                                let name =
                                    change.what.name().map(str::to_owned).unwrap_or_else(|| {
                                        change
                                            .path
                                            .file_name()
                                            .unwrap_or_default()
                                            .to_string_lossy()
                                            .into_owned()
                                    });
                                let amount = format!(
                                    "{}{}",
                                    if change.by() < 0 { "−" } else { "+" },
                                    bytes(change.by().unsigned_abs())
                                );
                                button(("recent", i), format!("{path}, {amount}"))
                                    .tooltip(tip(path))
                                    .px_0()
                                    .text_size(px(12.))
                                    .h(px(25.))
                                    .child(dot(change.kind))
                                    .child(line().flex_1().text_ellipsis_middle().child(name))
                                    .child(line().flex_none().child(amount))
                                    .on_click(cx.listener(|s, _, w, cx| s.run(Go(Changes), w, cx)))
                            }),
                    ),
            );
        }
        notes
    }

    pub(super) fn overview(
        &self,
        width: f32,
        height: f32,
        rail: bool,
        short: bool,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let wide = width >= 860.;
        let split = wide
            && (self.status.partial
                || self.status.judging
                || !self.recent.is_empty()
                || self
                    .cleanup
                    .groups
                    .iter()
                    .any(|g| matches!(g.verdict, Verdict::Unknown | Verdict::Check)));
        let map_width = width - 36. - if split { 380. } else { 0. };
        col()
            .w(px(width))
            .child(self.chart(width, rail, short, cx))
            .child(
                div()
                    .flex()
                    .mx(px(18.))
                    .gap(px(if split { 24. } else { 12. }))
                    .when(!split, |d| {
                        d.flex_col()
                            .when(!wide, |d| d.child(self.highlights(false, cx)))
                    })
                    .when(!self.rows.is_empty(), |d| {
                        d.child(self.map(
                            map_width,
                            if split {
                                height.max(298.)
                            } else {
                                height.max(195.)
                            },
                            w,
                            cx,
                        ))
                    })
                    .when(split, |d| d.child(self.highlights(true, cx))),
            )
            .child(self.tools(width, cx).id("tools"))
            .when(self.rows.is_empty(), |d| {
                d.child(div().h(px(120.)).child(self.empty(cx)))
            })
    }

    pub(super) fn map(&self, width: f32, height: f32, w: &Window, cx: &Context<Self>) -> Div {
        let bounds = Rect {
            x: 0.,
            y: 0.,
            w: width + 3.,
            h: height + 3.,
        };
        let mut boxes = Vec::new();
        let mut expanded = false;
        layout(&self.map.tiles, bounds, &mut |tile, r| {
            if !tile.inside.is_empty() && r.h > 85. && r.w > 180. {
                expanded = true;
                boxes.push((tile, Rect { h: 30., ..r }, None));
                layout(
                    &tile.inside,
                    Rect {
                        y: 30.,
                        h: r.h - 30.,
                        ..r
                    },
                    &mut |child, area| boxes.push((child, area, tile.id)),
                );
            } else {
                boxes.push((tile, r, None));
            }
        });
        let mut cells = Vec::new();
        for (tile, r, parent) in boxes {
            if r.w <= 4. || r.h <= 4. {
                continue;
            }
            let (id, n, kind) = (tile.id, tile.bytes, tile.kind);
            let name = id.map_or_else(|| "Other files".into(), |id| familiar(&self.disk, id));
            let nested = cells.is_empty() && expanded;
            let path = match (id.or(parent), self.query.page) {
                (Some(folder), _) | (None, Folder(folder)) => place(&self.disk.path(folder)),
                _ => self
                    .paths
                    .iter()
                    .map(|p| place(p))
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            let label = format!("{name} · {path} · {}", bytes(n));
            let size = if r.w >= 105. { 12. } else { 11. };
            let caption = if nested {
                format!("{name}   {}", bytes(n))
            } else {
                name
            };
            // A small tile gives up some of its margin when it can say more that way.
            let says = [(9., 9.), (9., 5.), (5., 5.)].map(|(across, down)| {
                let width = r.w - 3. - 2. * across;
                let height = r.h - 3. - 2. * down;
                let lines = if width >= 22. && height >= 16. {
                    fit(w, &caption, size, width, (height / 16.) as usize)
                } else {
                    vec![]
                };
                let room = !nested && !lines.is_empty() && height >= 16. * (lines.len() + 1) as f32;
                let amount = room.then(|| bytes(n)).filter(|n| fits(w, n, 11., width));
                (across, down, lines, amount)
            });
            let most = |(.., lines, amount): &(_, _, Vec<_>, Option<_>)| {
                (lines.is_empty(), amount.is_none())
            };
            let (across, down, lines, amount) = says.into_iter().min_by_key(most).unwrap();
            let mut fill = rgb(kind.color());
            fill.a = if id.is_none() {
                0.14
            } else if kind == Kind::Other {
                [0.29, 0.38, 0.23, 0.32][cells.len() % 4]
            } else {
                0.3
            };
            let mut hover = fill;
            hover.a += 0.13;
            let cell = col()
                .id(("tile", cells.len()))
                .role(Role::Button)
                .aria_label(label.clone())
                .cursor_pointer()
                .tooltip(tip(label))
                .absolute()
                .left(px(r.x))
                .top(px(r.y))
                .w(px(r.w - 3.))
                .h(px(r.h - 3.))
                .overflow_hidden()
                .rounded(px(5.))
                .bg(fill)
                .hover(move |d| d.bg(hover))
                // A margin around nothing would widen the narrowest tiles.
                .when(!lines.is_empty(), |d| d.px(px(across)).py(px(down)))
                .line_height(px(16.))
                .children(lines.into_iter().map(|line| {
                    div()
                        .text_size(px(size))
                        .font_weight(FontWeight::MEDIUM)
                        .child(line)
                }))
                .when_some(amount, |d, amount| {
                    d.child(div().text_size(px(11.)).text_color(rgb(SUB)).child(amount))
                })
                .on_click(cx.listener(move |s, _, w, cx| {
                    match id {
                        Some(id) if s.disk[id].dir() => s.run(Go(Folder(id)), w, cx),
                        Some(id) => s.explain(id, cx),
                        None if let Some(folder) = parent => s.run(Go(Folder(folder)), w, cx),
                        None if s.query.page == Overview => s.run(Go(Browse), w, cx),
                        None => s.scroll.list.scroll_to(ListOffset {
                            item_ix: 1,
                            offset_in_item: px(0.),
                        }),
                    }
                    cx.notify();
                }));
            cells.push(cell);
        }
        div()
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .children(cells)
    }
}

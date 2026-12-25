use crate::{
    advice::{Advice, Verdict},
    app::{Page, Panel, Plan, PlanRow, Strata},
    commands::{Cmd, Cmd::*},
    kind::Kind,
    report::{Standing, Why},
    text::{age, bytes, place, usage_note},
};
use gpui::{prelude::*, *};
use std::borrow::Cow;
pub const MUTED: u32 = 0xa1a3aa;
pub struct Icons;
impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'><path fill='none' stroke='#000' stroke-width='1.8' stroke-linecap='round' stroke-linejoin='round' d='{path}'/></svg>"
        );
        Ok(Some(svg.into_bytes().into()))
    }
    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
// Each column is a share of indexed allocation. Ordered dithering keeps the matrix crisp at 1×.
pub fn spectrum(color: u32, active: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, w, _| {
            let cols = (f32::from(b.size.width) / 5.).round().max(1.) as usize;
            let rows = (f32::from(b.size.height) / 5.).round().max(1.) as usize;
            let step = f32::from(b.size.width) / cols as f32;
            let matrix = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
            let mut tint = rgb(color);
            for x in 0..cols {
                for y in 0..rows {
                    let threshold = matrix[(y % 4) * 4 + x % 4] as f32;
                    let amount = (1. - y as f32 / rows as f32) * 11.;
                    tint.a = if !active {
                        0.18
                    } else if threshold < amount {
                        0.38
                    } else {
                        0.96
                    };
                    let origin =
                        b.origin + point(px((x as f32 * step).round()), px((y * 5) as f32));
                    let bounds = Bounds::new(origin, size(px(step.min(4.)), px(4.)));
                    w.paint_quad(fill(bounds, tint));
                }
            }
        },
    )
    .size_full()
}

pub const BG: u32 = 0x141517;
pub const SIDE: u32 = 0x1c1d20;
pub const SEAM: u32 = 0x303136;
pub const TEXT: u32 = 0xf5f5f6;
pub const SUB: u32 = 0xc5c6cb;
pub const GOLD: u32 = 0xffbc64;
pub const RED: u32 = 0xff8d82;
impl Standing {
    pub fn color(self) -> u32 {
        self.verdict().map_or(SUB, Verdict::color)
    }

    pub fn amount(self, size: u64, back: Option<u64>) -> String {
        recovery(size, back.filter(|_| !self.stays()))
    }
}

pub fn recovery(size: u64, back: Option<u64>) -> String {
    match back {
        Some(n) => format!("{} back", bytes(n)),
        None => format!("{} on disk", bytes(size)),
    }
}

impl Verdict {
    pub fn color(self) -> u32 {
        match self {
            Self::Safe => 0x81d6a4,
            Self::Unknown => SUB,
            Self::Check => 0xefa267,
            Self::OnlyCopy => RED,
        }
    }
}
pub const FOLDER: &str = "M2 7V5Q2 4 4 4H9L12 7H20Q22 7 22 9V18Q22 20 20 20H4Q2 20 2 18ZM2 10H22";
pub const FILE: &str = "M5 3Q5 2 6 2H14L20 8V21Q20 22 19 22H6Q5 22 5 21ZM14 2V8H20M9 13H15M9 17H14";
pub const DRIVE: &str = "M2 14L5 5H19L22 14V19H2ZM2 14H22M17 16.5H18";
pub const MORE: &str = "M5 12h.1M12 12h.1M19 12h.1M4 12a1 1 0 1 1 2 0a1 1 0 1 1 -2 0M11 12a1 1 0 1 1 2 0a1 1 0 1 1 -2 0M18 12a1 1 0 1 1 2 0a1 1 0 1 1 -2 0";
pub const DOWN: &str = "M5 9L12 16L19 9";
pub const RIGHT: &str = "M9 5L16 12L9 19";
pub const CROSS: &str = "M6 6L18 18M6 18L18 6";
pub const TICK: &str = "M4 12L10 18L20 6";
pub const SEARCH: &str =
    "M17.5 10.25A7.25 7.25 0 1 1 3 10.25A7.25 7.25 0 1 1 17.5 10.25ZM15.5 15.5L21 21";
pub const FILTER: &str = "M3 6H21M6 12H18M10 18H14";
pub const RELOAD: &str = "M20 10A8 8 0 1 0 19 17M20 4V10H14";
pub const BIN: &str = "M3 6H21M5 6L6 21H18L19 6M9 6V3H15V6M10 10V17M14 10V17";
pub const INFO: &str = "M22 12A10 10 0 1 1 2 12A10 10 0 1 1 22 12M12 17V11H10M12 7V7.4";
pub const COPY: &str = "M8 8H21V21H8ZM4 16H3V3H16V4";
pub const BUILD: &str = "M13 4L20 11L16 15L9 8L6 9L3 6L6 3Z M11 10L2 19L5 22L14 13";
pub const CODE: &str = "M7 6L1 12L7 18M17 6L23 12L17 18M14 4L10 20";

impl Page {
    pub fn icon(self) -> &'static str {
        use Page::*;
        match self {
            Overview => "M4 20V12H7V20ZM11 20V4H14V20ZM18 20V8H21V20Z",
            Large => FILE,
            Changes => "M3 12A9 9 0 1 1 6 19M3 6V12H9M12 7V12L16 14",
            Repos | Worktrees => CODE,
            Duplicates | Group(_) => COPY,
            Cleanup | Generated => {
                "M10 5Q11 13 18 14Q11 15 10 22Q9 15 2 14Q9 13 10 5ZM18 2V8M15 5H21"
            }
            Skipped => "M5 10H19V21H5ZM8 10V7A4 4 0 0 1 16 7V10",
            _ => FOLDER,
        }
    }
}

pub fn icon(path: &'static str, side: f32, color: u32) -> Svg {
    svg()
        .path(path)
        .size(px(side))
        .flex_none()
        .text_color(rgb(color))
}
pub fn row() -> Div {
    div().flex().items_center()
}
pub fn col() -> Div {
    div().flex().flex_col()
}
pub fn line() -> Div {
    div().min_w_0().truncate()
}
pub fn small() -> Div {
    line().text_size(px(12.)).text_color(rgb(MUTED))
}
pub fn dot(k: Kind) -> Div {
    div()
        .size(px(8.))
        .flex_none()
        .rounded(px(2.))
        .bg(rgb(k.color()))
}
struct Tip(SharedString);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.))
            .py(px(6.))
            .max_w(px(345.))
            .whitespace_normal()
            .shadow_lg()
            .rounded(px(6.))
            .bg(rgb(0x333438))
            .text_color(rgb(TEXT))
            .text_size(px(12.))
            .child(self.0.clone())
    }
}
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .justify_center()
        .flex_none()
        .rounded(px(6.))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .hover(|s| s.bg(rgba(0xffffff13)))
        .active(|s| s.bg(rgba(0xffffff24)))
}
pub fn action(cmd: Cmd, cx: &Context<Strata>) -> Stateful<Div> {
    let (label, key) = cmd.info();
    button(label, label)
        .tooltip(tip(format!("{label}  {}", keys(key))))
        .on_click(cx.listener(move |s, _, w, cx| s.run(cmd, w, cx)))
}
pub fn menu(id: &'static str, items: impl Into<Vec<Cmd>>, cx: &Context<Strata>) -> Stateful<Div> {
    let items = items.into();
    button(id, id)
        .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| s.menu(&items, e.position(), cx)))
}
fn keys(key: &str) -> String {
    key.replace("cmd-shift-", "⇧⌘")
        .replace("cmd-", "⌘")
        .replace("backspace", "⌫")
        .replace("down", "↓")
        .to_uppercase()
}

impl Strata {
    pub fn input(&self, palette: bool, cx: &Context<Self>) -> Stateful<Div> {
        let (label, field) = if palette {
            ("Find a command", &self.search)
        } else {
            ("Filter", &self.field)
        };
        row()
            .id(label)
            .role(Role::SearchInput)
            .aria_label(label)
            .aria_value(field.to_string())
            .h(px(29.))
            .gap(px(6.))
            .px(px(8.))
            .rounded(px(7.))
            .bg(rgb(0x26272a))
            .border_1()
            .border_color(rgb(if self.typing() { GOLD } else { SEAM }))
            .child(icon(SEARCH, 15., MUTED))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .child(self.text_field(field, label, GOLD, cx)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if palette {
                        s.search.press(e)
                    } else {
                        s.panel = None;
                        s.operation = None;
                        s.editing = true;
                        s.field.press(e)
                    }
                    cx.notify();
                }),
            )
            .when(!palette, |d| {
                d.child(
                    action(Reset, cx)
                        .size(px(18.))
                        .px_0()
                        .child(icon(CROSS, 13., SUB)),
                )
            })
    }

    fn option(&self, i: usize, c: Cmd, cx: &Context<Self>) -> Stateful<Div> {
        let cursor = self.menu_index;

        let (label, key) = c.info();
        let selected = self.checked(c);
        button(("choice", i), label)
            .role(Role::MenuItem)
            .aria_selected(selected)
            .h(px(30.))
            .w_full()
            .when(i == cursor, |d| {
                d.aria_active_descendant().bg(rgb(0x414146))
            })
            .when(matches!(c, Trash | EmptyTrash), |d| d.text_color(rgb(RED)))
            .child(
                row()
                    .w(px(16.))
                    .when(selected, |d| d.child(icon(TICK, 14., GOLD))),
            )
            .child(line().flex_1().child(label))
            .when_some(
                if let Go(Page::Category(k)) = c {
                    Some(k)
                } else {
                    None
                },
                |d, k| {
                    d.child(small().child(bytes(self.disk.totals[k as usize])))
                        .child(dot(k))
                },
            )
            .child(small().child(keys(key)))
            .on_click(cx.listener(move |s, _, w, cx| {
                s.panel = None;
                s.run(c, w, cx)
            }))
    }

    fn options(
        &self,
        at: Option<Point<Pixels>>,
        size: Size<Pixels>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let cmds = self.choices();
        let palette = at.is_none();
        let width = if palette {
            (f32::from(size.width) - 36.).min(450.)
        } else {
            284.
        };
        let top = if palette {
            (f32::from(size.height) * 0.13).min(125.)
        } else {
            8.
        };
        let pad = if palette { 55. } else { 12. };
        let height = (cmds.len().clamp(1, if palette { 10 } else { 16 }) as f32 * 30.)
            .min(f32::from(size.height) - top - pad - 12.);
        let point = at.unwrap_or_else(|| point((size.width - px(width)) / 2., px(top)));
        let x = point.x.clamp(px(6.), size.width - px(width + 6.));
        let y = point.y.clamp(px(6.), size.height - px(height + pad + 6.));
        let items = cmds.len();
        let choices = uniform_list(
            "choices",
            items,
            cx.processor(move |s, r: std::ops::Range<usize>, _, cx| {
                let list = &cmds;
                r.map(|i| s.option(i, list[i], cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.menu_scroll)
        .h(px(height));
        panel()
            .id("options")
            .absolute()
            .left(x)
            .top(y)
            .w(px(width))
            .p(px(5.))
            .role(Role::Menu)
            .when(palette, |d| {
                d.child(div().p(px(6.)).child(self.input(true, cx)))
            })
            .when(items == 0, |d| {
                d.child(small().p(px(7.)).child("No matching commands"))
            })
            .when(items > 0, |d| d.child(choices))
    }

    pub fn inspector(&self, width: Pixels) -> bool {
        width >= px(1040.) && matches!(self.panel, Some(Panel::Details(_) | Panel::Looking(_)))
    }

    pub fn details(&self, size: Size<Pixels>, cx: &Context<Self>) -> Stateful<Div> {
        let side = self.inspector(size.width);
        let frame = if side {
            col()
                .h_full()
                .w(px(355.))
                .flex_none()
                .border_l_1()
                .border_color(rgb(SEAM))
                .bg(rgb(SIDE))
        } else {
            panel()
                .w((size.width - px(30.)).min(px(490.)))
                .max_h(size.height - px(24.))
        }
        .id("details")
        .role(if side { Role::Pane } else { Role::Dialog })
        .p(px(18.))
        .gap(px(13.));
        match self.panel.as_ref().unwrap() {
            Panel::Looking(path) => frame
                .aria_label("Looking into this…")
                .child(
                    line()
                        .font_weight(FontWeight::MEDIUM)
                        .child("Looking into this…"),
                )
                .child(small().text_ellipsis_middle().child(place(path)))
                .child(action(Cancel, cx).child("Cancel")),
            Panel::Details(found) => self.explanation(frame, found, side, cx),
            _ => unreachable!(),
        }
    }

    fn explanation(
        &self,
        frame: Stateful<Div>,
        found: &Why,
        side: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let (item, advice) = (&found.item, &found.advice);
        let standing = advice.standing();
        let space = if standing.stays() {
            ("On disk", Some(bytes(item.bytes)))
        } else {
            (
                "Comes back",
                found
                    .frees
                    .map(|n| format!("{} after you empty the Trash", bytes(n))),
            )
        };
        // In the same order as `strata why`.
        let facts = [
            ("Location", Some(place(&item.path))),
            (standing.name(), Some(advice.why.clone())),
            space,
            ("Clean with", advice.tool.map(Into::into)),
            ("Get it back", advice.back.clone()),
            ("In use by", found.used_by.clone()),
            (
                "Part of",
                found.part_of.as_ref().map(|part| place(&part.path)),
            ),
            ("Project", found.project.as_deref().map(place)),
            ("Download", found.source.clone()),
            ("Changed", Some(age(item.changed))),
        ];
        let facts = facts
            .into_iter()
            .filter_map(|(name, text)| Some((name, text?)));
        let what = item.what.unwrap_or(item.kind.name());
        let label = format!("What is this? {what}");
        frame
            .aria_label(label)
            .child(
                line()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(what),
            )
            .child(
                col()
                    .id("facts")
                    .when(side, |d| d.flex_1())
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.detail_scroll)
                    .gap(px(if side { 18. } else { 11. }))
                    .children(facts.enumerate().map(|(i, (name, text))| {
                        row()
                            .id(("fact", i))
                            .role(Role::Label)
                            .aria_label(format!("{name}, {text}"))
                            .items_start()
                            .flex_none()
                            .gap(px(if side { 3. } else { 10. }))
                            .when(side, |d| d.flex_col())
                            .child(
                                small()
                                    .flex_none()
                                    .w(px(88.))
                                    .text_color(rgb(if i == 1 { standing.color() } else { MUTED }))
                                    .child(name),
                            )
                            .child(
                                div()
                                    .when(side, |d| d.w_full())
                                    .when(!side, |d| d.flex_1())
                                    .min_w_0()
                                    .whitespace_normal()
                                    .child(text),
                            )
                    })),
            )
            .child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .when(self.command_text().is_some(), |d| {
                        d.child(
                            action(CopyCommand, cx)
                                .text_color(rgb(GOLD))
                                .child("Copy command"),
                        )
                    })
                    .child(
                        action(Cancel, cx)
                            .aria_label("Done")
                            .bg(rgb(0x414146))
                            .px(px(14.))
                            .child("Done"),
                    ),
            )
    }

    fn planned(
        &self,
        plan: &Plan,
        row_index: usize,
        height: f32,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let (name, detail, amount, standing, open) = match plan.rows[row_index] {
            PlanRow::Group(i, open) => {
                let group = &plan.groups[i];
                (
                    format!("{} · {}", group.name, group.count),
                    group.why.clone(),
                    recovery(group.bytes, group.frees),
                    group.standing(),
                    Some(open),
                )
            }
            PlanRow::Item(i) => {
                let (id, a) = &plan.items[i];
                (
                    self.cleanup_name(*id),
                    place(&self.disk.path(*id)),
                    recovery(self.disk[*id].bytes, plan.alone(i, self)),
                    a.standing(),
                    None,
                )
            }
        };
        let warning = match plan.rows[row_index] {
            PlanRow::Item(i) if plan.items[i].1.verdict >= Verdict::Check => {
                Some(&plan.items[i].1.why)
            }
            _ => None,
        };
        let label = format!(
            "{name}, {detail}, {amount}. {}. {}",
            standing.name(),
            warning.map_or("", |s| s.as_str())
        );
        let focus = self.menu_index == row_index && !plan.groups.is_empty();
        row()
            .id(("path", row_index))
            .w_full()
            .role(Role::ListItem)
            .aria_label(label.clone())
            .tooltip(tip(label))
            .h(px(height))
            .gap(px(6.))
            .px(px(5.))
            .rounded(px(5.))
            .when(focus, |d| d.bg(rgb(SEAM)))
            .when_some(open, |d, open| {
                d.role(Role::Button)
                    .aria_expanded(open)
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(0x39393d)))
                    .child(icon(if open { DOWN } else { RIGHT }, 14., SUB))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(Panel::Confirm(plan)) = &mut s.panel {
                            s.menu_index = row_index;
                            plan.disclose(row_index, None);
                            cx.notify();
                        }
                    }))
            })
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                line()
                                    .flex_1()
                                    .text_ellipsis_middle()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(name),
                            )
                            .child(small().flex_none().text_color(rgb(TEXT)).child(amount)),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .when(open.is_some(), |d| {
                                d.child(
                                    small()
                                        .flex_none()
                                        .text_color(rgb(standing.color()))
                                        .child(standing.name()),
                                )
                            })
                            .child(
                                small()
                                    .when(open.is_none(), |d| d.text_ellipsis_middle())
                                    .when(open.is_some() && height > 48., |d| {
                                        d.whitespace_normal().line_clamp(2)
                                    })
                                    .child(detail),
                            ),
                    )
                    .when_some(warning, |d, why| {
                        d.child(
                            small()
                                .text_color(rgb(standing.color()))
                                .child(format!("{}. {why}", standing.name())),
                        )
                    }),
            )
    }

    pub fn overlay(&self, size: Size<Pixels>, cx: &Context<Self>) -> Option<Div> {
        let state = self.panel.as_ref()?;
        let shade = row()
            .absolute()
            .inset_0()
            .occlude()
            .justify_center()
            .when(!matches!(state, Panel::Menu(..)), |d| {
                d.bg(rgba(0x00000075))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, w, cx| s.run(Cancel, w, cx)),
            );
        match state {
            Panel::Menu(_, at) => return Some(shade.child(self.options(Some(*at), size, cx))),
            Panel::Details(_) | Panel::Looking(_) => {
                return Some(shade.child(self.details(size, cx)));
            }
            Panel::Palette => return Some(shade.child(self.options(None, size, cx))),
            _ => {}
        }
        let (title, detail, n) = match state {
            Panel::Usage => (
                "Disk usage".into(),
                usage_note(&self.disk, self.disk.startup_used()?),
                0,
            ),
            Panel::Confirm(plan) => {
                let n = plan.items.len();
                let what = if n == 1 {
                    "1 item".into()
                } else {
                    format!("{n} items")
                };
                let mut detail =
                    format!("{} comes back when you empty the Trash.", bytes(plan.back));
                let lost = plan.items.iter();
                match lost.filter(|(_, a)| a.verdict == Verdict::OnlyCopy).count() {
                    0 => {}
                    1 if n == 1 => detail.push_str(" Something in it is nowhere else."),
                    1 => detail.push_str(" One of them has something that is nowhere else."),
                    lost => {
                        detail += &format!(" {lost} of them have something that is nowhere else.")
                    }
                }
                (
                    format!("Move {what} to the Trash?"),
                    detail,
                    plan.rows.len(),
                )
            }
            Panel::Empty(items) => (
                "Delete for good?".into(),
                format!(
                    "Only what Strata moved to the Trash, about {}. You can’t undo this.",
                    bytes(items.iter().map(|item| item.frees).sum())
                ),
                items.len(),
            ),
            Panel::Failed(m) => (
                format!("{} left in place", m.failed.len()),
                self.receipt.as_ref().map_or_else(
                    || "Nothing changed.".into(),
                    |receipt| receipt.message.clone(),
                ),
                m.failed.len(),
            ),
            Panel::Error(e) => ("Can’t finish this action".into(), e.clone(), 0),
            Panel::Planning => ("Checking your selection…".into(), String::new(), 0),
            Panel::Moving(label) => ((*label).into(), String::new(), 0),
            _ => unreachable!(),
        };
        let confirm = matches!(state, Panel::Confirm(_) | Panel::Empty(_));
        // What speaks against moving something needs another line.
        let warned = |(_, a): &(u32, Advice)| a.verdict >= Verdict::Check;
        let warned = matches!(state, Panel::Confirm(plan) if plan.items.iter().any(warned));
        let compact_groups = size.width < px(520.)
            && matches!(state, Panel::Confirm(plan) if !plan.groups.is_empty());
        let height = if warned || compact_groups { 66. } else { 48. };
        let accept = if matches!(state, Panel::Empty(_)) {
            "Delete for good"
        } else {
            "Move to Trash"
        };
        let mut dialog = panel()
            .id("dialog")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .w((size.width - px(30.)).min(px(490.)))
            .p(px(18.))
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .id("detail")
                    .whitespace_normal()
                    .text_color(rgb(SUB))
                    .role(Role::Label)
                    .aria_value(detail.clone())
                    .child(detail),
            );
        if n > 0 {
            dialog = dialog.child(
                uniform_list(
                    "plan",
                    n,
                    cx.processor(move |s, r: std::ops::Range<usize>, _, cx| {
                        r.map(|i| {
                            let (path, note) = match &s.panel {
                                Some(Panel::Empty(items)) => {
                                    (items[i].from.clone(), bytes(items[i].frees))
                                }
                                Some(Panel::Confirm(plan)) => {
                                    return s.planned(plan, i, height, cx);
                                }
                                Some(Panel::Failed(m)) => m.failed[i].clone(),
                                _ => unreachable!(),
                            };
                            let full = place(&path);
                            let spoken = format!("{full}, {note}");
                            let (name, note) = if confirm {
                                let name = path.file_name().unwrap_or_default();
                                let folder = place(path.parent().unwrap_or(&path));
                                let name = name.to_string_lossy().into_owned();
                                (name, format!("{note} · {folder}"))
                            } else {
                                (full, note)
                            };
                            col()
                                .id(("path", i))
                                .h(px(height))
                                .justify_center()
                                .role(Role::ListItem)
                                .aria_label(spoken.clone())
                                .tooltip(tip(spoken))
                                .child(line().text_ellipsis_middle().child(name))
                                .child(small().text_ellipsis_middle().child(note))
                        })
                        .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.menu_scroll)
                .h((size.height - px(212.)).min(px(height * n.min(7) as f32)))
                .bg(rgb(SIDE))
                .px(px(7.)),
            );
        }
        Some(
            shade.child(dialog.when(!matches!(state, Panel::Moving(_)), |d| {
                d.child(
                    row()
                        .justify_end()
                        .gap(px(8.))
                        .when(
                            matches!(state, Panel::Failed(_))
                                && self.receipt.as_ref().is_some_and(|r| r.undo.is_some()),
                            |d| d.child(action(Undo, cx).text_color(rgb(GOLD)).child("Undo")),
                        )
                        .child(action(Cancel, cx).bg(rgb(0x414146)).px(px(14.)).child(
                            if confirm || matches!(state, Panel::Planning) {
                                "Cancel"
                            } else {
                                "Done"
                            },
                        ))
                        .when(confirm, |d| {
                            d.child(
                                action(Accept, cx)
                                    .aria_label(accept)
                                    .bg(rgb(0xb63830))
                                    .child(accept),
                            )
                        }),
                )
            })),
        )
    }
}

fn panel() -> Div {
    col()
        .occlude()
        .rounded(px(12.))
        .bg(rgb(0x26272b))
        .border_1()
        .border_color(rgb(0x48494e))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

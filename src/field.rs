//! A line of editable text, with the caret, selection, clipboard and input methods of a Mac field.
use crate::{
    app::{Panel, Strata},
    ui::MUTED,
};
use gpui::{prelude::*, *};
use std::{
    cell::RefCell,
    ops::{Deref, Range},
    rc::Rc,
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, PartialEq)]
pub enum Step {
    Letter,
    Word,
    Line,
}

/// Moves the caret, taking the selection with it when `select` is set.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = strata, no_json)]
pub struct MoveCaret {
    pub step: Step,
    pub forward: bool,
    pub select: bool,
}

/// Deletes the selection, or else what the caret would move over.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = strata, no_json)]
pub struct Erase {
    pub step: Step,
    pub forward: bool,
}

#[derive(Clone, Default)]
pub struct TextField {
    text: String,
    /// The selection runs from here to the caret, in either direction.
    anchor: usize,
    caret: usize,
    /// What an input method is still composing.
    marked: Option<Range<usize>>,
    /// The pointer went down in the text and is still held.
    pressed: bool,
    drawn: Rc<RefCell<Drawn>>,
}

/// The text as last painted, to tell which letter is at a point.
#[derive(Default)]
struct Drawn {
    line: ShapedLine,
    left: Pixels,
    scroll: Pixels,
}

impl Deref for TextField {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl TextField {
    pub fn clear(&mut self) {
        self.edit(0..self.text.len(), "");
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
    }

    /// Replaces the selection. Only the first line of `text` fits in a field.
    pub fn insert(&mut self, text: &str) {
        self.edit(self.selection(), text.lines().next().unwrap_or_default());
    }

    pub fn selected(&self) -> &str {
        &self.text[self.selection()]
    }

    pub fn step(&mut self, to: &MoveCaret) {
        let selection = self.selection();
        let caret = if !to.select && to.step == Step::Letter && !selection.is_empty() {
            if to.forward {
                selection.end
            } else {
                selection.start
            }
        } else {
            self.boundary(self.caret, to.step, to.forward)
        };
        self.select(if to.select { self.anchor } else { caret }, caret);
    }

    pub fn erase(&mut self, what: &Erase) {
        let mut range = self.selection();
        if range.is_empty() {
            let other = self.boundary(self.caret, what.step, what.forward);
            range = self.caret.min(other)..self.caret.max(other);
        }
        self.edit(range, "");
    }

    /// Places the caret at the pointer, or selects the word or line under repeated clicks.
    pub fn press(&mut self, event: &MouseDownEvent) {
        let at = self.index_at(event.position.x);
        match event.click_count {
            1 => {
                self.select(
                    if event.modifiers.shift {
                        self.anchor
                    } else {
                        at
                    },
                    at,
                );
                self.pressed = true;
            }
            2 => {
                let word = self.text.split_word_bound_indices();
                let (start, word) = word
                    .take_while(|(i, _)| *i <= at)
                    .last()
                    .unwrap_or_default();
                self.select(start, start + word.len());
            }
            _ => self.select_all(),
        }
    }

    fn drag(&mut self, x: Pixels) {
        let at = self.index_at(x);
        self.select(self.anchor, at);
    }

    fn index_at(&self, x: Pixels) -> usize {
        let drawn = self.drawn.borrow();
        let at = drawn
            .line
            .closest_index_for_x(x - drawn.left + drawn.scroll);
        self.text.floor_char_boundary(at)
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn select(&mut self, anchor: usize, caret: usize) {
        (self.anchor, self.caret, self.marked) = (anchor, caret, None);
    }

    fn edit(&mut self, range: Range<usize>, text: &str) {
        let caret = range.start + text.len();
        self.text.replace_range(range, text);
        self.select(caret, caret);
    }

    fn boundary(&self, from: usize, step: Step, forward: bool) -> usize {
        let (before, after) = self.text.split_at(from);
        match (step, forward) {
            (Step::Letter, true) => from + after.graphemes(true).next().map_or(0, str::len),
            (Step::Letter, false) => {
                before
                    .grapheme_indices(true)
                    .next_back()
                    .unwrap_or_default()
                    .0
            }
            (Step::Word, true) => {
                let word = after.unicode_word_indices().next();
                word.map_or(self.text.len(), |(i, word)| from + i + word.len())
            }
            (Step::Word, false) => {
                before
                    .unicode_word_indices()
                    .next_back()
                    .unwrap_or_default()
                    .0
            }
            (Step::Line, true) => self.text.len(),
            (Step::Line, false) => 0,
        }
    }

    // Input methods count in UTF-16.
    fn utf16(&self, range: &Range<usize>) -> Range<usize> {
        let count = |at| self.text[..at].encode_utf16().count();
        count(range.start)..count(range.end)
    }

    fn utf8(&self, range: &Range<usize>) -> Range<usize> {
        let index = |at| {
            let mut seen = 0;
            let mut letters = self.text.char_indices();
            letters
                .find(|(_, letter)| {
                    let found = seen >= at;
                    seen += letter.len_utf16();
                    found
                })
                .map_or(self.text.len(), |(i, _)| i)
        };
        index(range.start)..index(range.end)
    }
}

impl Strata {
    pub fn typing(&self) -> bool {
        self.editing && self.panel.is_none() || matches!(self.panel, Some(Panel::Palette))
    }
    fn field(&mut self) -> &mut TextField {
        if matches!(self.panel, Some(Panel::Palette)) {
            &mut self.search
        } else {
            &mut self.field
        }
    }
    pub fn type_text(&mut self, change: impl FnOnce(&mut TextField), cx: &mut Context<Self>) {
        if !self.typing() {
            return;
        }
        change(self.field());
        if matches!(self.panel, Some(Panel::Palette)) {
            self.menu_index = 0;
            self.menu_scroll = Default::default();
        } else if self.query.text != *self.field {
            self.query.text = self.field.to_string();
            self.refilter(cx);
        }
        cx.notify();
    }
    pub fn text_field(
        &self,
        field: &TextField,
        placeholder: &'static str,
        caret: u32,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = cx.entity();
        let focus = self.focus.clone().unwrap();
        let editing = self.typing();
        let field = field.clone();
        let layout = move |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
            let style = window.text_style();
            let size = style.font_size.to_pixels(window.rem_size());
            let empty = field.text.is_empty();
            let run = |len, underline: bool| TextRun {
                len,
                font: style.font(),
                color: if empty {
                    rgb(MUTED).into()
                } else {
                    style.color
                },
                underline: underline.then(|| UnderlineStyle {
                    thickness: px(1.),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let text = SharedString::from(if empty {
                placeholder.to_owned()
            } else {
                field.text.clone()
            });
            let marked = field.marked.clone().unwrap_or_default();
            let runs = [
                run(marked.start, false),
                run(marked.len(), true),
                run(text.len() - marked.end, false),
            ];
            let mut line = window
                .text_system()
                .shape_line(text.clone(), size, &runs, None);
            let width = bounds.size.width;
            if !editing && line.width() > width {
                let runs = [run(text.len(), false)];
                let mut wrapper = window.text_system().line_wrapper(style.font(), size);
                let (text, runs) =
                    wrapper.truncate_line(text, width, "…", &runs, TruncateFrom::End);
                line = window.text_system().shape_line(text, size, &runs, None);
            }
            let overflow = (line.width() - width).max(px(0.));
            let at = line.x_for_index(field.caret);
            let mut drawn = field.drawn.borrow_mut();
            let scroll = if editing && !empty {
                drawn.scroll.max(at - width).min(at).clamp(px(0.), overflow)
            } else {
                px(0.)
            };
            *drawn = Drawn {
                line,
                left: bounds.left(),
                scroll,
            };
            drop(drawn);
            field
        };
        canvas(layout, move |bounds, field, window, cx| {
            if editing {
                let input = ElementInputHandler::new(bounds, view.clone());
                window.handle_input(&focus, input, cx);
            }
            if field.pressed {
                let held = view.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        held.update(cx, |p, cx| {
                            p.field().drag(e.position.x);
                            p.field().pressed = e.dragging();
                            cx.notify();
                        });
                    }
                });
                let held = view.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        held.update(cx, |p, cx| {
                            p.field().pressed = false;
                            cx.notify();
                        });
                    }
                });
            }
            let drawn = field.drawn.borrow();
            let origin = bounds.origin - point(drawn.scroll, px(0.));
            let at = |index| origin.x + drawn.line.x_for_index(index);
            let half = point(px(0.), (drawn.line.ascent + drawn.line.descent) / 2.);
            let mark = |left, right, color: u32| {
                let [start, end] = [left, right].map(|x| point(x, bounds.center().y));
                fill(Bounds::from_corners(start - half, end + half), rgb(color))
            };
            let selection = field.selection();
            // Lets the caret stand clear of the letters at either end.
            let bounds = bounds.dilate(px(1.));
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                if editing && !selection.is_empty() {
                    window.paint_quad(mark(at(selection.start), at(selection.end), 0x75532c));
                }
                let height = bounds.size.height - px(2.);
                let _ = drawn
                    .line
                    .paint(origin, height, TextAlign::Left, None, window, cx);
                if editing && selection.is_empty() {
                    let x = if field.text.is_empty() {
                        origin.x
                    } else {
                        at(field.caret)
                    };
                    window.paint_quad(mark(x - px(0.5), x + px(0.5), caret));
                }
            });
        })
        .size_full()
    }
}

impl EntityInputHandler for Strata {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let field = self.field();
        let range = field.utf8(&range);
        adjusted.replace(field.utf16(&range));
        Some(field.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let field = self.field();
        Some(UTF16Selection {
            range: field.utf16(&field.selection()),
            reversed: field.caret < field.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let field = if matches!(self.panel, Some(Panel::Palette)) {
            &self.search
        } else {
            &self.field
        };
        Some(field.utf16(field.marked.as_ref()?))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.field().marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Function keys arrive as private-use letters.
        let unprintable = |c: char| c.is_control() || ('\u{f700}'..='\u{f8ff}').contains(&c);
        if text.contains(unprintable) {
            return;
        }
        self.type_text(
            |field| {
                let range = range.map(|range| field.utf8(&range));
                let range = range.or(field.marked.clone()).unwrap_or(field.selection());
                field.edit(range, text);
            },
            cx,
        );
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.type_text(
            |field| {
                let range = range.map(|range| field.utf8(&range));
                let range = range.or(field.marked.clone()).unwrap_or(field.selection());
                let start = range.start;
                field.edit(range, text);
                if let Some(selected) = selected {
                    let before = field.utf16(&(0..start)).end;
                    let within = before + selected.start..before + selected.end;
                    let within = field.utf8(&within);
                    field.select(within.start, within.end);
                }
                field.marked = (!text.is_empty()).then(|| start..start + text.len());
            },
            cx,
        );
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let field = self.field();
        let range = field.utf8(&range);
        let drawn = field.drawn.borrow();
        let at = |index| drawn.left - drawn.scroll + drawn.line.x_for_index(index);
        Some(Bounds::from_corners(
            point(at(range.start), bounds.top()),
            point(at(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let field = self.field();
        Some(field.utf16(&(0..field.index_at(point.x))).end)
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.typing()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn field(text: &str) -> TextField {
        let mut field = TextField::default();
        field.insert(text);
        field
    }

    fn step(step: Step, forward: bool, select: bool) -> MoveCaret {
        MoveCaret {
            step,
            forward,
            select,
        }
    }

    #[test]
    fn letters_words_and_selections_are_edited_whole() {
        let mut field = field("Beyoncé 👩‍👩‍👧 live");
        field.step(&step(Step::Word, false, false));
        field.step(&step(Step::Letter, false, false));
        let back = |step| Erase {
            step,
            forward: false,
        };
        field.erase(&back(Step::Letter));
        assert_eq!(&*field, "Beyoncé  live");
        field.erase(&back(Step::Word));
        assert_eq!(&*field, " live");
        field.step(&step(Step::Line, true, true));
        assert_eq!(field.selected(), " live");
        field.insert("Lemonade\nwith a second line");
        assert_eq!(&*field, "Lemonade");
        field.step(&step(Step::Letter, false, true));
        field.step(&step(Step::Letter, false, true));
        assert_eq!(field.selected(), "de");
        // An arrow without shift collapses the selection to its own side.
        field.step(&step(Step::Letter, false, false));
        field.insert("!");
        assert_eq!(&*field, "Lemona!de");
        field.erase(&back(Step::Line));
        assert_eq!(&*field, "de");
    }

    #[test]
    fn positions_convert_to_utf16_and_back() {
        let field = field("né🎵x");
        for (bytes, units) in [(0..0, 0..0), (1..3, 1..2), (3..7, 2..4), (7..8, 4..5)] {
            assert_eq!(field.utf16(&bytes), units);
            assert_eq!(field.utf8(&units), bytes);
        }
    }
}

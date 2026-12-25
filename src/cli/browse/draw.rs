use super::super::{
    print::{bar, label},
    terminal::{Ink::*, Page},
};
use super::{Browser, Order, changed};
use crate::text::{age, bytes, count, place};

impl Browser {
    pub(super) fn draw(&self, page: &mut Page, height: usize) {
        if self.review
            && let Some(plan) = &self.plan
        {
            plan.choice.draw(page, height, &plan.weights, None);
            return;
        }
        let width = page.width;
        let path = place(&self.index.path(self.folder));
        let size = if self.trail.is_empty() {
            self.index.total()
        } else {
            self.index[self.folder].bytes
        };
        page.title("Browse")
            .add(Accent, format!("   {}   ", bytes(size)))
            .text(path);
        let mut status = page.row();
        let at = if self.visible.is_empty() {
            0
        } else {
            self.cursor + 1
        };
        let order = match self.order {
            Order::Size => "Largest first",
            Order::Name => "By name",
            Order::Newest => "Newest first",
            Order::Oldest => "Oldest first",
        };
        status.add(
            Quiet,
            format!(
                "{} of {}   {order}   ",
                count(at as u64),
                count(self.visible.len() as u64)
            ),
        );
        if self.typing || !self.filter.is_empty() {
            status.add(Accent, "/ ").text(&self.filter);
            if self.typing {
                status.add(Accent, "▏");
            }
        } else {
            let safe = self.safe.get(&self.folder);
            if let Some(&safe) = safe {
                status.add(Good, format!("{} safe to remove   ", bytes(safe)));
            }
            if self.judging.is_some() {
                status.add(Quiet, "Checking what could go…");
            } else if let Some(all) = self.all.get(&self.folder).filter(|&all| Some(all) != safe) {
                status.text(format!("{} could go", bytes(*all)));
            }
        }
        let mut footer = page.blank();
        footer.row().add(Quiet, "─".repeat(width));
        if self.current().is_some() {
            self.explain(&mut footer);
        }
        footer.lines.resize(
            footer.lines.len().clamp(5, height.saturating_sub(9).max(5)),
            String::new(),
        );
        if let Some(notice) = &self.notice {
            match notice {
                Ok(message) => footer.row().add(Good, message),
                Err(message) => footer.row().add(Caution, message),
            };
        }
        if self.changing.is_some() {
            footer.title("Updating the Trash…");
        } else if !self.marks.is_empty() {
            let mut row = footer.row();
            row.add(Bold, format!("{} selected   ", self.marks.len()));
            if let Some(plan) = &self.plan {
                row.add(
                    Good,
                    format!("{} back after emptying the Trash", bytes(plan.back)),
                );
            } else if self.planning.is_some() {
                row.add(Quiet, "Checking…");
            }
        }
        let end = height.saturating_sub(footer.lines.len() + 2).max(3);
        if self.reading.is_some() {
            page.row().add(Quiet, "Reading folder…");
        } else if self.visible.is_empty() {
            if !self.filter.is_empty() {
                page.title("No matches.").text("   Esc clears the filter.");
            } else if self.index[self.folder].incomplete() || matches!(self.notice, Some(Err(_))) {
                page.row().add(Caution, "Couldn’t read this folder.");
            } else {
                page.title("Empty folder.");
            }
        } else {
            self.list(page, end.saturating_sub(3));
        }
        page.lines.resize(end, String::new());
        page.lines.extend(footer.lines);
        if self.typing {
            page.row()
                .add(Accent, "Type to filter   Enter finish   Esc clear");
            page.row();
        } else if self.review || self.changing.is_some() {
            page.row().add(
                Quiet,
                if self.review {
                    "Preparing review…   Esc back"
                } else {
                    "Please wait…"
                },
            );
            page.row();
        } else {
            page.row().add(
                Accent,
                "↑↓ move   → open   ← back   Space pick   a all   r review",
            );
            let mut row = page.row();
            row.add(Accent, "/ filter  s sort  u put back  ");
            #[cfg(target_os = "macos")]
            row.add(Accent, "f Finder  ");
            row.add(Accent, "q quit");
        }
        page.lines.truncate(height);
    }

    fn list(&self, page: &mut Page, room: usize) {
        let width = page.width;
        let listing = &self.rows.listing;
        let bars = (width / 9).min(18);
        let kind = if width >= 76 {
            self.rows
                .kind_width
                .min(width.saturating_sub(55 + bars).max(14))
                + 2
        } else {
            0
        };
        let mut header = page.row();
        header
            .cell(Quiet, "          Size", 16 + bars)
            .add(Quiet, "Could go  ")
            .cell(Quiet, "Changed", 11);
        if kind > 0 {
            header.cell(Quiet, "Kind", kind);
        }
        header.add(Quiet, "Name");
        let start = self
            .cursor
            .saturating_sub(room / 2)
            .min(self.visible.len().saturating_sub(room));
        for (position, &id) in self.visible.iter().enumerate().skip(start).take(room) {
            let node = &listing[id];
            let current = position == self.cursor;
            let path = listing.path(id);
            let (mark, ink) = if self.marks.contains(&path) {
                ("[x] ", Good)
            } else if self.marks.inside(&path) {
                ("[in]", Caution)
            } else if super::selection::managed(listing, id).is_some() {
                ("tool", Quiet)
            } else {
                ("[ ] ", Quiet)
            };
            let mut row = page.row();
            let plus = if node.incomplete() { "+" } else { " " };
            row.add(Accent, if current { "› " } else { "  " })
                .add(ink, mark)
                .add(
                    if current { Bold } else { Plain },
                    format!("{:>8}{plus} ", bytes(node.bytes)),
                )
                .cell(
                    Kind(node.kind),
                    &bar(node.bytes, self.rows.largest, bars.saturating_sub(2)),
                    bars,
                );
            // Green is only what is safe, all of it.
            let safe = self.safe.get(&id);
            match self.all.get(&id).or(safe) {
                Some(all) => {
                    let ink = if Some(all) == safe { Good } else { Plain };
                    row.add(ink, format!("{:>8}  ", bytes(*all)))
                }
                None if self.judging.is_some() => row.add(Quiet, "       …  "),
                None => row.add(Quiet, "       ·  "),
            };
            row.cell(Quiet, &age(changed(listing, id)), 11);
            if kind > 0 {
                row.cell(
                    Plain,
                    label(node.kind, node.what.name(), node.dir(), kind - 2),
                    kind - 2,
                )
                .text("  ");
            }
            let slash = if node.dir() { "/" } else { "" };
            let name = listing.name(id).to_string_lossy();
            row.add(
                if current { Accent } else { Plain },
                format!("{name}{slash}"),
            );
        }
    }

    fn explain(&self, page: &mut Page) {
        let found = match &self.detail {
            Some(Ok(found)) => found,
            Some(Err(error)) => {
                page.row().add(Caution, error.to_string());
                return;
            }
            None => {
                page.row().add(Quiet, "Looking…");
                return;
            }
        };
        let advice = &found.advice;
        page.row()
            .add(advice.verdict.into(), advice.verdict.name())
            .text("   ")
            .add(
                Bold,
                label(
                    found.item.kind,
                    found.item.what,
                    found.item.folder,
                    usize::MAX,
                ),
            )
            .add(Quiet, format!("   {} on disk", bytes(found.item.bytes)));
        page.note("", &advice.why, Plain);
        if let Some(tool) = advice.tool
            && self.notice.is_none()
        {
            page.note("Clean with  ", tool, Accent);
        }
        if let Some(back) = &advice.back {
            page.note("Get it back  ", back, Accent);
        }
        if let Some(who) = &found.used_by {
            page.note("In use by  ", who, Caution);
        }
        if let Some(part) = &found.part_of {
            page.row().add(Quiet, "Part of  ").text(place(&part.path));
        } else if let Some(project) = &found.project {
            page.row().add(Quiet, "Project  ").text(place(project));
        }
    }
}

//! Keep every filtered id in rows for copying paths and planning a move.
//! The cursor, on the other hand, moves through what can be seen.
use super::*;
use crate::report::{Group, Sort};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Suggestion {
    pub group: usize,
    pub id: Option<u32>,
}

#[derive(Default)]
pub struct Cleanup {
    pub groups: Vec<Group>,
    pub visible: Vec<Suggestion>,
}

impl Query {
    pub(super) fn groups(&self, disk: &Listing, judged: &Judged, rows: &[u32]) -> Vec<Group> {
        let mut groups = vec![];
        if matches!(self.page, Page::Cleanup | Page::Overview) {
            let shown = (self.page == Page::Cleanup && self.filtered())
                .then(|| rows.iter().copied().collect::<HashSet<_>>());
            groups = report::groups(
                disk,
                &judged.advice,
                judged.weights.as_ref().unwrap_or(&Default::default()),
                |i| {
                    let id = judged.advice[i].id;
                    id != GONE && shown.as_ref().is_none_or(|set| set.contains(&id))
                },
            );
            // Keep sections in the same order as their weights arrive.
            groups.sort_by_key(|g| (g.standing(), Reverse(g.bytes)));
        }
        groups
    }
}

impl Strata {
    pub(super) fn set_groups(&mut self, groups: Vec<Group>, changed: bool, cursor: Option<u32>) {
        self.cleanup.groups = groups;
        if self.query.page == Page::Cleanup {
            self.outline();
            if changed {
                self.picked.cursor = cursor.and_then(|id| {
                    self.cleanup
                        .visible
                        .iter()
                        .position(|line| line.id == Some(id))
                });
                self.picked.anchor = self.picked.cursor;
            }
            let list = &self.scroll.list;
            if list.item_count() != self.item_count() {
                let top = list.logical_scroll_top();
                list.reset(self.item_count());
                list.scroll_to(top);
            } else {
                list.remeasure();
            }

            if std::mem::take(&mut self.review_safe) {
                self.select_all(None);
            }
            if let Some((verdict, sort)) = self.show_group.take()
                && let Some(i) = self.cleanup.visible.iter().position(|r| {
                    let g = &self.cleanup.groups[r.group];
                    g.verdict == verdict && g.sort == sort
                })
            {
                self.point(i);
                if self.cleanup.visible[i].id.is_none() {
                    self.disclose(i, true);
                }
                self.scroll.list.scroll_to(ListOffset {
                    item_ix: i,
                    offset_in_item: px(0.),
                });
            }
        }
    }

    pub fn item_count(&self) -> usize {
        if self.query.page == Page::Cleanup {
            self.cleanup.visible.len()
        } else {
            self.rows.len()
        }
    }

    pub fn focused_group(&self) -> Option<usize> {
        let row = self.cleanup.visible.get(self.picked.cursor?)?;
        row.id.is_none().then_some(row.group)
    }

    pub fn expanded(&self, group: &Group) -> bool {
        group.count > 1
            && self
                .query
                .expanded
                .iter()
                .any(|(verdict, sort)| *verdict == group.verdict && *sort == group.sort)
    }

    pub fn disclose(&mut self, i: usize, open: bool) {
        let number = self.cleanup.visible[i].group;
        let mut lines = self.cleanup.visible.iter();
        let header = lines.position(|line| line.group == number).unwrap();
        let group = &self.cleanup.groups[number];
        if open != self.expanded(group) {
            let key = (group.verdict, group.sort.clone());
            let start = header + 1;
            if open {
                self.query.expanded.push(key);
                self.scroll.list.splice(start..start, group.count);
            } else {
                self.query.expanded.retain(|k| *k != key);
                self.scroll.list.splice(start..start + group.count, 0);
            }
            self.outline();
        }
        self.point(header);
        self.scroll.list.scroll_to_reveal_item(header);
    }

    pub fn fold(&mut self) -> bool {
        if let Some(i) = self.picked.cursor
            && let Some(row) = self.cleanup.visible.get(i)
            && self.expanded(&self.cleanup.groups[row.group])
        {
            self.disclose(i, false);
            return true;
        }
        false
    }

    pub(super) fn outline(&mut self) {
        let mut visible = Vec::new();
        for (group, g) in self.cleanup.groups.iter().enumerate() {
            if g.count > 1 {
                visible.push(Suggestion { group, id: None });
                if !self.expanded(g) {
                    continue;
                }
            }
            for &member in &g.members {
                visible.push(Suggestion {
                    group,
                    id: Some(self.judged.advice[member].id),
                });
            }
        }
        self.cleanup.visible = visible;
    }

    /// What can be chosen from a group all at once.
    fn eligible(&self, group: &Group) -> Vec<u32> {
        if group.verdict == Verdict::OnlyCopy || group.sort == Sort::Tools {
            return vec![];
        }
        let ids = group.members.iter().map(|&i| self.judged.advice[i].id);
        ids.filter(|id| !self.manual.contains(id)).collect()
    }

    pub fn group_choice(&self, group: &Group) -> Option<Toggled> {
        let mut choices = self.eligible(group).into_iter().map(|id| self.goes(id));
        let first = choices.next()?;
        Some(if choices.all(|on| on == first) {
            first.into()
        } else {
            Toggled::Mixed
        })
    }

    pub(super) fn choose(&mut self, i: usize, toggle: bool, range: bool) {
        let anchor = if range {
            self.picked.anchor.unwrap_or(i)
        } else {
            i
        };
        if !toggle {
            self.picked = Selection::default();
        }
        self.picked.cursor = Some(i);
        self.picked.anchor = Some(anchor);
        for line in &self.cleanup.visible[anchor.min(i)..=anchor.max(i)] {
            let group = &self.cleanup.groups[line.group];
            let mut ids = match line.id {
                Some(id) if self.movable(id) && !(range && self.manual.contains(&id)) => vec![id],
                // What is in an open one has lines of its own.
                None if !(range && self.expanded(group)) => self.eligible(group),
                _ => continue,
            };
            // What goes with something else can only stay when that does.
            ids.retain(|&id| range || self.goes_with(id).is_none());
            let yes = range || !toggle || ids.iter().any(|id| !self.picked.ids.contains(id));
            for id in ids {
                self.picked.set(id, yes);
            }
        }
        self.update_total();
    }
}

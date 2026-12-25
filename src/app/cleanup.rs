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

impl Strata {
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
        let row = self.cleanup.visible[i];
        let group = &self.cleanup.groups[row.group];
        let key = (group.verdict, group.sort.clone());
        let header = self
            .cleanup
            .visible
            .iter()
            .position(|r| r.group == row.group)
            .unwrap();
        self.picked.cursor = Some(header);
        self.picked.anchor = Some(header);
        if open != self.expanded(group) {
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
            let many = g.count > 1 && g.verdict != Verdict::OnlyCopy;
            if many {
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

    pub fn group_choice(&self, group: &Group) -> Option<Toggled> {
        if group.verdict == Verdict::OnlyCopy || group.sort == Sort::Tools {
            return None;
        }
        let mut choices = group
            .members
            .iter()
            .map(|&i| self.judged.advice[i].id)
            .filter(|id| !self.manual.contains(id))
            .map(|id| self.picked.ids.contains(&id));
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
        let indices = anchor.min(i)..=anchor.max(i);
        for line in &self.cleanup.visible[indices] {
            if let Some(id) = line.id {
                if self.movable(id) && !(range && self.manual.contains(&id)) {
                    self.picked.set(
                        &self.disk,
                        id,
                        range || !toggle || !self.picked.ids.contains(&id),
                    );
                }
            } else {
                let group = &self.cleanup.groups[line.group];
                if let Some(state) = self.group_choice(group) {
                    let yes = range || !toggle || state != Toggled::True;
                    for &member in &group.members {
                        let id = self.judged.advice[member].id;
                        if !self.manual.contains(&id) {
                            self.picked.set(&self.disk, id, yes);
                        }
                    }
                }
            }
        }
        self.update_total();
    }
}

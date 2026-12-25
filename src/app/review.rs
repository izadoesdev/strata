//! Looking up a path, weighing a selection and changing files all run off the window thread.
use super::{Page, Panel, Strata};
use crate::{
    advice::{Advice, Judge, Verdict},
    busy::Busy,
    engine::{Judged, Order},
    index::Listing,
    journal::{Journal, Outcome, Trashed},
    report::{self, Group, Why},
    text::{bytes, place},
    trash,
    weigh::{Weights, weigh},
};
use gpui::Context;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, atomic::AtomicU64},
};

/// Everything about one thing, with what comes back.
fn look(disk: &Listing, id: u32, path: PathBuf, measured: Option<u64>) -> Result<Why, String> {
    let mut found = if disk[id].dir() {
        report::why(&Judge::new(disk, None), id)
    } else {
        let info = path.symlink_metadata();
        let info = info.map_err(|e| format!("{} · {e}", place(&path)))?;
        report::why_file(&path, &info, &Busy::now())
    };
    found.frees = measured.or_else(|| {
        let weights = weigh(&[path], &AtomicU64::default(), &|| false);
        weights.map(|weights| weights.back(|_| true))
    });
    Ok(found)
}

#[derive(Clone, Copy)]
pub enum PlanRow {
    Item(usize),
    Group(usize, bool),
}

pub struct Plan {
    /// What goes, with what there is to say about it. What speaks against that comes first.
    pub items: Vec<(u32, Advice)>,
    pub back: u64,
    pub groups: Vec<Group>,
    pub rows: Vec<PlanRow>,
    // A mixed selection can include things the engine never weighed.
    measured: Option<Weights>,
    judged: Arc<Judged>,
}

impl Plan {
    // Never reorder the underlying items. A partial move needs their original weight positions.
    fn outline(&mut self, disk: &Listing) {
        if self.items.len() <= 7 {
            self.rows.extend((0..self.items.len()).map(PlanRow::Item));
            return;
        }
        self.groups = if let Some(weights) = &self.measured {
            let advice: Vec<_> = self
                .items
                .iter()
                .map(|(id, a)| Advice {
                    id: *id,
                    ..a.clone()
                })
                .collect();
            report::groups(disk, &advice, weights, |_| true)
        } else {
            let index: HashMap<_, _> = self
                .items
                .iter()
                .enumerate()
                .map(|(i, (id, _))| (*id, i))
                .collect();
            let advice = &self.judged.advice;
            let weights = self.judged.weights.as_ref().unwrap();
            let mut groups =
                report::groups(disk, advice, weights, |i| index.contains_key(&advice[i].id));
            for group in &mut groups {
                for i in &mut group.members {
                    *i = index[&advice[*i].id];
                }
            }
            groups
        };
        self.groups.sort_by_key(|g| Reverse(g.verdict));
        for (i, group) in self.groups.iter().enumerate() {
            if group.count > 1 && group.verdict != Verdict::OnlyCopy {
                self.rows.push(PlanRow::Group(i, false));
            } else {
                self.rows
                    .extend(group.members.iter().copied().map(PlanRow::Item));
            }
        }
    }

    pub fn disclose(&mut self, row: usize, expand: Option<bool>) {
        let Some(PlanRow::Group(i, open)) = self.rows.get_mut(row) else {
            return;
        };
        if expand == Some(*open) {
            return;
        }
        *open = !*open;
        let members = &self.groups[*i].members;
        let start = row + 1;
        if *open {
            self.rows
                .splice(start..start, members.iter().copied().map(PlanRow::Item));
        } else {
            self.rows.drain(start..start + members.len());
        }
    }

    pub fn alone(&self, i: usize, s: &Strata) -> Option<u64> {
        match &self.measured {
            Some(weights) => weights.alone(i),
            None => s.alone(self.items[i].0),
        }
    }

    fn send(self, disk: &Listing, copies: &crate::engine::Matches) -> (Outcome, u64) {
        let advice: Vec<_> = self.items.iter().map(|(_, advice)| advice).collect();
        let doubts = Judge::new(disk, None).doubts(&advice);
        let mut stay = vec![];
        let mut go = vec![];
        for (id, advice) in &self.items {
            match doubts.get(&advice.id) {
                Some(why) => stay.push((disk.path(*id), why.clone())),
                None => go.push(*id),
            }
        }
        let mut outcome = trash::move_all(disk, copies, &go);
        outcome.failed.extend(stay);
        let back = if outcome.done.len() == self.items.len() {
            self.back
        } else {
            let moved: HashSet<_> = outcome.done.iter().map(|item| &item.from).collect();
            let gone = |id| id != crate::index::GONE && moved.contains(&disk.path(id));
            match self.measured {
                Some(weights) => weights.back(|i| gone(self.items[i].0)),
                None => self
                    .judged
                    .weights
                    .as_ref()
                    .unwrap()
                    .back(|i| gone(self.judged.advice[i].id)),
            }
        };
        (outcome, back)
    }
}

pub struct Receipt {
    pub message: String,
    pub undo: Option<u64>,
}

impl Receipt {
    pub fn moved(items: &[Trashed], back: u64) -> Self {
        let count = items.len();
        let what = if count == 1 {
            "1 item".into()
        } else {
            format!("{count} items")
        };
        Self {
            message: format!(
                "{what} moved to the Trash. {} comes back when you empty it.",
                bytes(back)
            ),
            undo: items.last().map(|item| item.time),
        }
    }
}

impl Strata {
    fn inspect(
        &mut self,
        panel: Panel,
        check: impl FnOnce() -> Result<Panel, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.detail_scroll = Default::default();
        self.menu_scroll = Default::default();
        self.menu_index = 0;
        self.panel = Some(panel);
        self.operation = Some(cx.spawn(async move |this, cx| {
            let panel = smol::unblock(check).await.unwrap_or_else(Panel::Error);
            this.update(cx, |s, cx| {
                s.panel = Some(panel);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn explain(&mut self, id: u32, cx: &mut Context<Self>) {
        let disk = self.disk.clone();
        let path = disk.path(id);
        let measured = self.alone(id);
        self.inspect(
            Panel::Looking(path.clone()),
            move || {
                let found = look(&disk, id, path, measured)?;
                Ok(Panel::Details(Box::new(found)))
            },
            cx,
        );
    }

    pub fn plan(&mut self, cx: &mut Context<Self>) {
        let (disk, copies, rows) = (self.disk.clone(), self.copies.clone(), self.rows.clone());
        let selected = self.picked.ids.clone();
        let exact = self.picked.back;
        let judged = self.judged.clone();
        self.inspect(
            Panel::Planning,
            move || {
                let ids: Vec<_> = rows
                    .iter()
                    .copied()
                    .filter(|id| selected.contains(id))
                    .collect();
                let ids = trash::plan(&disk, &copies, &ids)?;
                let known = judged.advice.iter().map(|a| (a.id, a.clone()));
                let mut advice: HashMap<_, _> = known.collect();
                let mut new = ids.clone();
                new.retain(|id| !advice.contains_key(id));
                let judge = Judge::new(&disk, None);
                advice.extend(new.iter().copied().zip(judge.each(&new)));
                // A file picked in Browse can turn out to be part of a managed store.
                if let Some(command) = selected.iter().find_map(|id| advice.get(id)?.tool) {
                    return Err(format!(
                        "An item has its own cleanup command. Use {command} instead."
                    ));
                }
                let about = |id| (id, advice.remove(&id).expect("advice"));
                let mut items: Vec<_> = ids.into_iter().map(about).collect();
                items.sort_by_key(|(_, advice)| Reverse(advice.verdict));
                let (back, measured) = match exact {
                    Some(back) => (back, None),
                    None => {
                        let paths: Vec<_> = items.iter().map(|&(id, _)| disk.path(id)).collect();
                        let weights =
                            weigh(&paths, &AtomicU64::default(), &|| false).unwrap_or_default();
                        (weights.back(|_| true), Some(weights))
                    }
                };
                let mut plan = Plan {
                    items,
                    back,
                    measured,
                    judged,
                    groups: vec![],
                    rows: vec![],
                };
                plan.outline(&disk);
                Ok(Panel::Confirm(Box::new(plan)))
            },
            cx,
        );
    }

    pub fn check_trash(&mut self, cx: &mut Context<Self>) {
        self.inspect(
            Panel::Planning,
            || {
                let items = journal()?.all();
                if items.is_empty() {
                    return Err("Nothing Strata moved is still in the Trash.".into());
                }
                Ok(Panel::Empty(items))
            },
            cx,
        );
    }

    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        match self.panel.take() {
            Some(Panel::Confirm(plan)) => {
                let (disk, copies) = (self.disk.clone(), self.copies.clone());
                self.change(
                    "Moving to the Trash…",
                    move || {
                        let (outcome, back) = plan.send(&disk, &copies);
                        let receipt = Receipt::moved(&outcome.done, back);
                        Ok((outcome, receipt))
                    },
                    cx,
                );
            }
            Some(Panel::Empty(items)) => self.change(
                "Deleting for good…",
                move || {
                    let outcome = journal()?.empty(items);
                    let message = format!("Deleted {} for good.", outcome.done.len());
                    Ok((
                        outcome,
                        Receipt {
                            message,
                            undo: None,
                        },
                    ))
                },
                cx,
            ),
            _ => {}
        }
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        let expected = self.receipt.as_ref().and_then(|r| r.undo);
        self.change(
            "Putting back…",
            move || {
                let journal = journal()?;
                let items = journal.last();
                let Some(last) = items.last() else {
                    return Err("There’s nothing in the Trash to put back.".into());
                };
                if expected.is_some_and(|time| last.time != time) {
                    return Err("The contents of the Trash changed. Nothing was put back.".into());
                }
                let outcome = journal.undo(items);
                let message = format!("Put back {} from the Trash.", outcome.done.len());
                Ok((
                    outcome,
                    Receipt {
                        message,
                        undo: None,
                    },
                ))
            },
            cx,
        );
    }

    fn change(
        &mut self,
        label: &'static str,
        action: impl FnOnce() -> Result<(Outcome, Receipt), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.menu_scroll = Default::default();
        self.menu_index = 0;
        self.panel = Some(Panel::Moving(label));
        self.operation = Some(cx.spawn(async move |this, cx| {
            let result = smol::unblock(action).await;
            this.update(cx, |s, cx| {
                match result {
                    Ok((mut outcome, receipt)) => {
                        if !outcome.changes.is_empty() {
                            s.order(Order::Refresh(std::mem::take(&mut outcome.changes)));
                        }
                        s.receipt = (!outcome.done.is_empty()).then_some(receipt);
                        s.panel = (!outcome.failed.is_empty()).then_some(Panel::Failed(outcome));
                        s.picked = Default::default();
                        if s.query.page == Page::Cleanup {
                            s.order(Order::Judge);
                        }
                    }
                    Err(reason) => {
                        s.receipt = None;
                        s.panel = Some(Panel::Error(reason));
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }
}

fn journal() -> Result<Journal, String> {
    Journal::open().ok_or_else(|| "Strata can’t find your Library folder.".into())
}

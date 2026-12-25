//! Looking up a path, weighing a selection and changing files all run off the window thread.
use super::{Page, Panel, Strata};
use crate::{
    advice::{Advice, Judge},
    engine::{Judged, Order},
    index::Listing,
    journal::{Journal, Outcome, Trashed},
    text::{bytes, place},
    trash,
    weigh::{Weights, weigh},
};
use gpui::Context;
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, atomic::AtomicU64},
};

pub struct Details {
    pub path: PathBuf,
    pub what: String,
    pub advice: Advice,
    pub project: Option<PathBuf>,
    pub used_by: Option<String>,
    pub part_of: Option<PathBuf>,
    pub back: u64,
}

impl Details {
    fn look(disk: &Listing, id: u32, path: PathBuf, measured: Option<u64>) -> Result<Self, String> {
        let node = &disk[id];
        let mut what = node.what.name().unwrap_or(node.kind.name());
        let (advice, project, used_by, part_of) = if node.dir() {
            let judge = Judge::new(disk, None);
            let whole = judge.whole(id);
            (
                judge.one(whole.unwrap_or(id)),
                judge.around(id).map(|id| disk.path(id)),
                judge.used_by(id).map(str::to_owned),
                whole.map(|id| disk.path(id)),
            )
        } else {
            let info = path
                .symlink_metadata()
                .map_err(|e| format!("{} · {e}", place(&path)))?;
            let checkout = path
                .ancestors()
                .skip(1)
                .find(|folder| folder.join(".git").exists());
            let file = crate::cli::file(&path, &info, checkout);
            what = file.item.what.unwrap_or(what);
            (
                file.advice,
                file.project,
                file.used_by,
                file.part_of.map(|part| part.path),
            )
        };
        let back = measured.unwrap_or_else(|| {
            let paths = std::slice::from_ref(&path);
            let weights = weigh(paths, &AtomicU64::default(), &|| false);
            weights.unwrap_or_default().back(|_| true)
        });
        Ok(Self {
            path,
            what: what.into(),
            advice,
            project,
            used_by,
            part_of,
            back,
        })
    }
}

pub struct Plan {
    pub ids: Vec<u32>,
    pub back: u64,
    // A mixed selection can include things the engine never weighed.
    measured: Option<Weights>,
    judged: Arc<Judged>,
    cleanup: bool,
}

impl Plan {
    fn send(self, disk: &Listing, copies: &crate::engine::Matches) -> (Outcome, u64) {
        let mut ids = self.ids.clone();
        let mut stayed = vec![];
        if self.cleanup {
            let selected: HashSet<_> = ids.iter().copied().collect();
            let advice: Vec<_> = self
                .judged
                .advice
                .iter()
                .filter(|a| selected.contains(&a.id))
                .collect();
            let doubts = Judge::new(disk, None).doubts(&advice);
            ids.retain(|id| !doubts.contains_key(id));
            stayed.extend(doubts.into_iter().map(|(id, why)| (disk.path(id), why)));
        }
        let mut outcome = trash::move_all(disk, copies, &ids);
        outcome.failed.extend(stayed);
        let back = if outcome.done.len() == self.ids.len() {
            self.back
        } else {
            let moved: HashSet<_> = outcome.done.iter().map(|item| &item.from).collect();
            let gone = |id| id != crate::index::GONE && moved.contains(&disk.path(id));
            match self.measured {
                Some(weights) => weights.back(|i| gone(self.ids[i])),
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
                Details::look(&disk, id, path, measured)
                    .map(|details| Panel::Details(Box::new(details)))
            },
            cx,
        );
    }

    pub fn plan(&mut self, cx: &mut Context<Self>) {
        let (disk, copies, rows) = (self.disk.clone(), self.copies.clone(), self.rows.clone());
        let selected = self.picked.ids.clone();
        let exact = self.picked.back;
        let judged = self.judged.clone();
        let cleanup = self.query.page == Page::Cleanup;
        self.inspect(
            Panel::Planning,
            move || {
                if judged
                    .advice
                    .iter()
                    .any(|a| a.tool.is_some() && selected.contains(&a.id))
                {
                    return Err("Use the command shown for this item.".into());
                }
                let ids: Vec<_> = rows
                    .iter()
                    .copied()
                    .filter(|id| selected.contains(id))
                    .collect();
                let ids = trash::plan(&disk, &copies, &ids)?;
                let (back, measured) = match exact {
                    Some(back) => (back, None),
                    None => {
                        let paths: Vec<_> = ids.iter().map(|&id| disk.path(id)).collect();
                        let weights =
                            weigh(&paths, &AtomicU64::default(), &|| false).unwrap_or_default();
                        (weights.back(|_| true), Some(weights))
                    }
                };
                Ok(Panel::Confirm(Plan {
                    ids,
                    back,
                    measured,
                    judged,
                    cleanup,
                }))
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

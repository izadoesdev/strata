//! The commands that change something. They only move things to the Trash, and only delete what
//! they moved there.
use super::{Filter, How, look, pick, print, show, why::examine};
use crate::{
    advice::{Judge, Verdict, enough, safe, up_to},
    engine::Matches,
    journal::{Journal, Outcome, Trashed},
    mac,
    report::{self, Acted},
    text::{parse_bytes, place},
    trash,
    weigh::weigh,
};
use std::{
    collections::HashSet,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    sync::atomic::AtomicU64,
};

/// Whether there is someone to ask.
pub(super) fn someone(how: &How) -> bool {
    !how.json && io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn clean(mut paths: Vec<PathBuf>, yes: bool, filter: &Filter, how: &How) -> io::Result<bool> {
    // Nobody has a folder called 20GB. If they do, they mean that.
    let first = paths.first().filter(|path| !path.exists());
    let wanted = first.and_then(|path| parse_bytes(path.to_str()?));
    if wanted.is_some() {
        paths.remove(0);
    }
    let listing = look(&paths, how, None)?;
    let judge = Judge::new(&listing, filter.idle);
    let mut advice = judge.all();
    let fits = filter.fits(&listing);
    advice.retain(|advice| fits(advice.id));
    let plan = !yes && !someone(how);
    let first = match wanted {
        _ if plan => up_to(Verdict::Check, &advice),
        // A list to choose from opens right away, and says more as soon as it can.
        None if !yes => &[],
        _ => safe(&advice),
    };
    let seen = AtomicU64::default();
    let weights = print::waiting("Weighing", &seen, || judge.weigh(first, &seen, &|| false));
    let mut weights = weights.unwrap_or_default();
    let mut chosen = match wanted {
        Some(wanted) => enough(&advice, &weights, wanted),
        None => (0..safe(&advice).len()).collect(),
    };
    if plan {
        let limit = filter.limit;
        let plan = report::clean(&listing, &advice, &weights, &chosen, wanted, limit);
        show(how, &plan, print::clean)?;
        return Ok(true);
    }
    if !yes {
        let Some(picked) = pick::choose(&listing, &judge, &advice, weights, chosen)? else {
            return Ok(true);
        };
        (chosen, weights) = picked;
    }

    let mut going: Vec<_> = chosen.iter().map(|&i| &advice[i]).collect();
    let doubts = judge.doubts(&going);
    going.retain(|advice| !doubts.contains_key(&advice.id));
    let ids: Vec<_> = going.iter().map(|advice| advice.id).collect();
    let matches = Matches::default();
    let plan = trash::plan(&listing, &matches, &ids).map_err(io::Error::other)?;
    let mut outcome = trash::move_all(&listing, &matches, &plan);
    let doubts = doubts.into_iter();
    let doubts = doubts.map(|(id, why)| (listing.path(id), why));
    outcome.failed.extend(doubts);
    let gone: HashSet<_> = outcome.done.iter().map(|item| &item.from).collect();
    let frees = weights.back(|i| gone.contains(&listing.path(advice[i].id)));
    finish(outcome, Some(frees), how, print::moved)
}

pub fn trash(paths: &[PathBuf], yes: bool, how: &How) -> io::Result<bool> {
    let found = paths
        .iter()
        .map(|path| examine(path, how, |listing| Judge::again(listing, None)));
    let (found, mut chosen): (Vec<_>, Vec<_>) =
        found.collect::<io::Result<Vec<_>>>()?.into_iter().unzip();
    // Strata can't tell about someone's own things, but they can, and `undo` puts them back.
    let doubtful = found
        .iter()
        .filter(|found| matches!(found.advice.verdict, Verdict::Check | Verdict::OnlyCopy));
    let doubtful: Vec<_> = doubtful.collect();
    if !yes && let Some(first) = doubtful.first() {
        if !someone(how) {
            let (path, why) = (place(&first.item.path), &first.advice.why);
            let message = format!("{path}: {why} Use --yes to move it anyway.");
            return Err(io::Error::other(message));
        }
        print::doubts(&doubtful)?;
        if !print::agreed("Move to the Trash anyway?")? {
            return Ok(true);
        }
    }
    // What is in something else here goes with it.
    let all: Vec<_> = chosen.iter().map(|item| item.path.clone()).collect();
    let inside = |path: &Path| {
        path.ancestors()
            .skip(1)
            .any(|around| all.iter().any(|path| path == around))
    };
    chosen.retain(|item| !inside(&item.path));
    chosen.sort_by(|a, b| a.path.cmp(&b.path));
    chosen.dedup_by(|a, b| a.path == b.path);
    let paths: Vec<_> = chosen.iter().map(|item| item.path.clone()).collect();
    let seen = AtomicU64::default();
    let weights = print::waiting("Weighing", &seen, || weigh(&paths, &seen, &|| false));
    let weights = weights.unwrap_or_default();
    for (i, item) in chosen.iter_mut().enumerate() {
        item.frees = weights.alone(i).unwrap_or(0);
    }
    let outcome = trash::send(chosen);
    let gone: HashSet<_> = outcome.done.iter().map(|item| &item.from).collect();
    let frees = weights.back(|i| gone.contains(&paths[i]));
    finish(outcome, Some(frees), how, print::moved)
}

pub(super) fn journal() -> io::Result<Journal> {
    Journal::open().ok_or_else(|| io::Error::other("Strata can’t find your Library folder."))
}

pub fn undo(how: &How) -> io::Result<bool> {
    let journal = journal()?;
    let outcome = journal.undo(journal.last());
    finish(outcome, None, how, print::undone)
}

pub fn empty(yes: bool, how: &How) -> io::Result<bool> {
    let journal = journal()?;
    let all = journal.all();
    if !yes && !all.is_empty() {
        if !someone(how) {
            let message =
                "This deletes for good what Strata moved to the Trash. Use --yes to do it.";
            return Err(io::Error::other(message));
        }
        print::trashed(&all)?;
        if !print::agreed("Delete for good?")? {
            return Ok(true);
        }
    }
    let before = free(&all);
    let (all, seen) = (all.clone(), AtomicU64::default());
    let folders = all.clone();
    let outcome = print::waiting("Deleting", &seen, || journal.empty(all));
    let frees = free(&folders).saturating_sub(before);
    let expected = outcome.done.iter().map(|item| item.frees).sum();
    finish(outcome, Some(frees), how, |answer, out| {
        print::emptied(answer, expected, out)
    })
}

/// Free space on every drive with some of these.
fn free(items: &[Trashed]) -> u64 {
    let trashes: HashSet<_> = items.iter().filter_map(|item| item.to.parent()).collect();
    let free = trashes.into_iter().filter_map(mac::capacity);
    free.map(|(_, free)| free).sum()
}

/// Says what happened. `false` when something went wrong.
fn finish(
    outcome: Outcome,
    frees: Option<u64>,
    how: &How,
    print: impl FnOnce(&Acted, &mut dyn io::Write) -> io::Result<()>,
) -> io::Result<bool> {
    let acted = Acted::new(outcome, frees);
    show(how, &acted, print)?;
    Ok(acted.failed.is_empty())
}

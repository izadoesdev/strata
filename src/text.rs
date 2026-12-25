//! How sizes, times and places read, in the window and on the command line.
use crate::index::{DATA, Index};
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
    time::UNIX_EPOCH,
};

pub fn bytes(n: u64) -> String {
    let mut value = n as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB", "PB"] {
        if value < 999.5 {
            break;
        }
        value /= 1000.;
        unit = next;
    }
    let decimals = usize::from(value < 100. && unit != "B");
    format!("{value:.decimals$} {unit}")
}

pub fn count(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    format!("{},{:03}", count(n / 1000), n % 1000)
}

pub fn unix_now() -> u64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_secs()
}

pub fn age(time: u32) -> String {
    if time == 0 {
        return "Unknown".into();
    }
    let secs = unix_now().saturating_sub(time.into());
    match secs {
        0..60 => "Just now".into(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        86400..172800 => "Yesterday".into(),
        172800..2592000 => format!("{}d ago", secs / 86400),
        2592000..31536000 => format!("{}mo ago", secs / 2592000),
        _ => format!("{}y ago", secs / 31536000),
    }
}

/// How long it has been since then, in words: "3 days", "2 months".
pub fn span(time: u32) -> String {
    let days = unix_now().saturating_sub(time.into()) / 86_400;
    let (count, unit) = match days {
        0..60 => (days, "day"),
        60..730 => (days / 30, "month"),
        _ => (days / 365, "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// The same as part of a sentence: "today", "3 days ago".
pub fn when(time: u32) -> String {
    match unix_now().saturating_sub(time.into()) / 86_400 {
        0 => "today".into(),
        1 => "yesterday".into(),
        _ => format!("{} ago", span(time)),
    }
}

/// Unix seconds this many days ago, to compare with `Node::changed`.
pub fn days_ago(days: u32) -> u32 {
    let time = unix_now().saturating_sub(u64::from(days) * 86400);
    time.min(u32::MAX.into()) as u32
}

/// A path as people write it: `~` for the home folder, and no hidden volume.
pub fn place(path: &Path) -> String {
    static HOME: LazyLock<PathBuf> = LazyLock::new(|| std::env::home_dir().unwrap_or_default());
    let path = path
        .strip_prefix(DATA)
        .map_or_else(|_| path.to_owned(), |rest| Path::new("/").join(rest));
    if path == *HOME {
        return "~".into();
    }
    let path = path
        .strip_prefix(&*HOME)
        .map_or_else(|_| path.clone(), |rest| Path::new("~").join(rest));
    path.to_string_lossy().into_owned()
}

/// Why the files found don't add up to the space macOS says is used.
pub fn usage_note(index: &Index, used: u64) -> String {
    let mut note = format!("macOS reports {} used. ", bytes(used));
    if let Some(both) = index.system_and_data {
        let outside = bytes(used - both);
        note += &format!("{outside} is outside the System and Data volumes. ");
    }
    let volumes = index.system_and_data.unwrap_or(used);
    let total = index.total();
    if volumes != total {
        let difference = bytes(volumes.abs_diff(total));
        let comparison = if volumes > total { "less" } else { "more" };
        note += &format!(
            "Files account for {difference} {comparison} than the scanned volumes. \
             Skipped paths, snapshots and shared blocks can affect the totals."
        );
    }
    note
}

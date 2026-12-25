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

/// The opposite: 500MB, 1.5 GB, 2GiB or a number of bytes.
pub fn parse_bytes(text: &str) -> Option<u64> {
    let (number, unit) = split(text)?;
    let factor: f64 = match unit.as_str() {
        "" | "b" => 1.,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        "t" | "tb" => 1e12,
        "kib" => 1024.,
        "mib" => 1_048_576.,
        "gib" => 1_073_741_824.,
        "tib" => 1_099_511_627_776.,
        _ => return None,
    };
    Some((number * factor) as u64)
}

/// The time this long ago, in Unix seconds: 12h, 30d, 2w, 6mo or 1y.
pub fn parse_ago(text: &str) -> Option<u32> {
    let (number, unit) = split(text)?;
    let factor = match unit.as_str() {
        "h" => 3600.,
        "d" => 86_400.,
        "w" => 7. * 86_400.,
        "mo" => 30. * 86_400.,
        "y" => 365. * 86_400.,
        _ => return None,
    };
    let time = unix_now().saturating_sub((number * factor) as u64);
    Some(time.min(u32::MAX.into()) as u32)
}

/// The same, or the start of a day: today, yesterday or 2026-12-01.
pub fn parse_since(text: &str) -> Option<u32> {
    let today = jiff::Zoned::now().date();
    let day = match text.to_ascii_lowercase().as_str() {
        "today" => today,
        "yesterday" => today.yesterday().ok()?,
        text => match text.parse() {
            Ok(day) => day,
            Err(_) => return parse_ago(text),
        },
    };
    let start = day.to_zoned(jiff::tz::TimeZone::system()).ok()?;
    start.timestamp().as_second().try_into().ok()
}

fn split(text: &str) -> Option<(f64, String)> {
    let text = text.trim();
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.');
    let (number, unit) = text.split_at(end.unwrap_or(text.len()));
    Some((number.parse().ok()?, unit.trim().to_ascii_lowercase()))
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

/// A path without the volume that macOS hides from people.
pub fn visible(path: &Path) -> PathBuf {
    match path.strip_prefix(DATA) {
        Ok(rest) => Path::new("/").join(rest),
        Err(_) => path.to_owned(),
    }
}

/// A path as people write it: `~` for the home folder, and no hidden volume.
pub fn place(path: &Path) -> String {
    static HOME: LazyLock<PathBuf> = LazyLock::new(|| std::env::home_dir().unwrap_or_default());
    let path = visible(path);
    if path == *HOME {
        return "~".into();
    }
    let path = path
        .strip_prefix(&*HOME)
        .map_or_else(|_| path.clone(), |rest| Path::new("~").join(rest));
    path.to_string_lossy().into_owned()
}

/// A path or a name for a command that someone pastes into a shell.
pub fn argument(text: &str) -> String {
    let (home, rest) = match text.strip_prefix("~/") {
        Some(rest) => ("~/", rest),
        None => ("", text),
    };
    if rest
        .chars()
        .all(|c| c.is_alphanumeric() || "/._-+:@,".contains(c))
    {
        return text.to_owned();
    }
    format!("{home}'{}'", rest.replace('\'', r"'\''"))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sizes_and_times_as_people_write_them() {
        for (text, size) in [
            ("100", Some(100)),
            ("1.5GB", Some(1_500_000_000)),
            ("20 g", Some(20_000_000_000)),
            ("1GiB", Some(1 << 30)),
            ("GB", None),
            ("-1GB", None),
            ("5 parsecs", None),
        ] {
            assert_eq!(parse_bytes(text), size, "{text}");
        }
        let days = |text| parse_ago(text).map(|time| (unix_now() - u64::from(time)) / 86_400);
        assert_eq!(
            [days("36h"), days("2w"), days("1y")],
            [Some(1), Some(14), Some(365)]
        );
        assert_eq!([days("3"), days("3m"), days("d")], [None; 3]);
        let day = parse_since("2026-12-01").unwrap();
        let next = parse_since("2026-12-02").unwrap();
        assert!((82_800..=90_000).contains(&(next - day)));
        assert!(parse_since("Yesterday") < parse_since("today"));
        assert_eq!([parse_since("Downloads"), parse_since("2026")], [None; 2]);
    }

    #[test]
    fn a_shell_reads_arguments_as_they_are() {
        for text in [
            "/a/b-c",
            "~/it's $(here); & \"there\"",
            "git@example.com:a/b.git",
        ] {
            let print = format!("printf %s {}", argument(text));
            let shell = std::process::Command::new("sh")
                .args(["-c", &print])
                .env("HOME", "/home/sam")
                .output();
            let heard = String::from_utf8(shell.unwrap().stdout).unwrap();
            assert_eq!(heard, text.replace('~', "/home/sam"));
        }
    }
}

use crate::{
    cache::Cache,
    duplicates,
    scan::{self, Index},
    ui::{age, bytes, usage_note},
};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    env,
    ffi::OsString,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    sync::atomic::Ordering::Relaxed,
};

const HELP: &str = "Usage: strata [COMMAND] [PATH ...] [--json]
  open         Open the Mac app for these folders or drives (paths only)
  query        Run reports against one in-memory scan (JSON lines on stdin)
  status       Volume capacity and free space, no scan (default)
  scan         File count and disk usage by root
  top          Largest folders, projects and files
  large        Files using at least 10 MB on disk
  projects     Git repositories and linked worktrees
  worktrees    Linked Git worktrees
  cleanup      Review cleanup suggestions and cautions
  categories   Usage by category
  duplicates   Verify file contents with SHA-256, reusing unchanged hashes
               Pass --no-cache to force fresh reads without saving hashes

Paths default to /. Ranked lists show 10 results unless you pass --limit N.
--min-bytes N filters by disk usage. Duplicates use file length and skip empty files.
Use --older-than DAYS with top, large, projects, worktrees or cleanup to hide recent
items and unknown dates. Last use includes changes and access to files inside folders.
    strata cleanup ~/Dev --older-than 30 --min-bytes 100000000
Reports leave scanned files untouched. Hashes stay in the local Strata cache.
Use -- before paths beginning with a dash.
--json prints one object. Partial results exit 1. Invalid arguments exit 2.
With query, send one array per line such as [\"top\",\"--limit\",\"3\"] or [\"cleanup\"].
Send [\"rescan\"] to pick up changes. End input to discard the index.
--help  --version";

const REPORTS: &[&str] = &[
    "status",
    "scan",
    "top",
    "large",
    "projects",
    "worktrees",
    "cleanup",
    "categories",
    "duplicates",
];

#[derive(Default)]
struct Query {
    command: String,
    paths: Vec<PathBuf>,
    limit: Option<usize>,
    min: Option<u64>,
    older_than: Option<u32>,
    json: bool,
    no_cache: bool,
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Query, String> {
    let mut q = Query::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") => {
                q.paths.extend(args.map(PathBuf::from));
                break;
            }
            Some("--json") => q.json = true,
            Some("--no-cache") => q.no_cache = true,
            Some("--limit") => {
                q.limit = args.next().and_then(|n| n.to_str()?.parse().ok());
                if matches!(q.limit, None | Some(0)) {
                    return Err("--limit needs a positive integer".into());
                }
            }
            Some("--min-bytes") => {
                q.min = args.next().and_then(|n| n.to_str()?.parse().ok());
                if q.min.is_none() {
                    return Err("--min-bytes needs a byte count".into());
                }
            }
            Some("--older-than") => {
                q.older_than = args.next().and_then(|n| n.to_str()?.parse().ok());
                if matches!(q.older_than, None | Some(0)) {
                    return Err("--older-than needs a positive number of days".into());
                }
            }
            Some(s @ ("--help" | "-h" | "--version" | "-V")) => {
                q.command = s.to_owned();
                return Ok(q);
            }
            Some(s) if s.starts_with('-') => return Err(format!("Unknown option {s}")),
            Some(s) if q.command.is_empty() => {
                if !REPORTS.contains(&s) && !matches!(s, "query" | "help") {
                    return Err(format!("Unknown command {s}"));
                }
                q.command = s.to_owned()
            }
            _ => q.paths.push(arg.into()),
        }
    }
    if q.command.is_empty() {
        q.command = "status".into();
    }
    if (q.min.is_some() || q.limit.is_some())
        && matches!(q.command.as_str(), "status" | "scan" | "query" | "help")
    {
        return Err("--min-bytes and --limit only apply to ranked lists".into());
    }
    if q.no_cache && q.command != "duplicates" {
        return Err("--no-cache applies to duplicates".into());
    }
    if q.older_than.is_some()
        && !matches!(
            q.command.as_str(),
            "top" | "large" | "projects" | "worktrees" | "cleanup"
        )
    {
        return Err("--older-than applies to top, large, projects, worktrees and cleanup".into());
    }
    Ok(q)
}

pub fn run() -> bool {
    let mut args = env::args_os();
    let exe = args.next().unwrap_or_default();
    let mut args = args.peekable();
    match args.peek() {
        None if Path::new(&exe).ends_with("Strata") => return false,
        Some(a) if a == "open" => {
            if args.skip(1).any(|p| p.as_encoded_bytes().starts_with(b"-")) {
                eprintln!("strata open accepts paths only");
                std::process::exit(2);
            }
            return false;
        }
        Some(a) if a.as_encoded_bytes().starts_with(b"-psn_") || Path::new(a).is_absolute() => {
            return false;
        }
        _ => {}
    }
    let mut q = parse(args).unwrap_or_else(|e| {
        eprintln!("strata: {e}\nTry strata --help");
        std::process::exit(2)
    });
    if q.paths.is_empty() {
        q.paths.push("/".into());
    }
    let mut out = io::stdout().lock();
    let result = if q.command == "query" {
        query(&q.paths, io::stdin().lock(), &mut out)
    } else {
        report(q, &mut out, &mut None)
    };
    match result {
        Ok(true) => true,
        Ok(false) => std::process::exit(1),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => true,
        Err(e) => {
            eprintln!("strata: {e}");
            std::process::exit(1)
        }
    }
}

fn query(paths: &[PathBuf], input: impl BufRead, out: &mut impl Write) -> io::Result<bool> {
    let mut index = None;
    let mut complete = true;
    for line in input.lines() {
        let line = line?;
        let request = serde_json::from_str::<Vec<String>>(&line)
            .map_err(|e| e.to_string())
            .and_then(|args| {
                if args == ["rescan"] {
                    index = None;
                    return Ok(Query {
                        command: "scan".into(),
                        ..Query::default()
                    });
                }
                let q = parse(args.into_iter().map(OsString::from))?;
                if !q.paths.is_empty() || !REPORTS.contains(&q.command.as_str()) {
                    return Err("Send a report command without paths, or rescan".to_owned());
                }
                Ok(q)
            });
        let result = request.and_then(|mut q| {
            q.paths = paths.to_vec();
            q.json = true;
            report(q, out, &mut index).map_err(|e| e.to_string())
        });
        match result {
            Ok(ok) => complete &= ok,
            Err(e) => {
                writeln!(out, "{}", json!({"error":e}))?;
                complete = false;
            }
        }
        out.flush()?;
    }
    Ok(complete)
}

fn report(q: Query, out: &mut impl Write, snapshot: &mut Option<Index>) -> io::Result<bool> {
    let mut rows = Vec::new();
    let mut skipped = 0;
    let mut summary = json!({"command": q.command});
    match q.command.as_str() {
        "--help" | "-h" | "help" => return writeln!(out, "{HELP}").map(|_| true),
        "--version" | "-V" => {
            return writeln!(out, "strata {}", env!("CARGO_PKG_VERSION")).map(|_| true);
        }
        "status" => {
            for path in q.paths {
                let Some((cap, free)) = scan::capacity(&path) else {
                    let error = std::io::Error::last_os_error();
                    eprintln!("strata: {}: {error}", path.display());
                    skipped += 1;
                    continue;
                };
                let path = path.to_string_lossy();
                if q.json {
                    rows.push(
                        json!({"path": path, "capacity_bytes": cap, "available_bytes": free}),
                    );
                } else {
                    writeln!(out, "{} free of {}   {path}", bytes(free), bytes(cap))?;
                }
            }
        }
        _ => {
            let reused = snapshot.is_some();
            if !reused {
                scan::prepare()?;
                *snapshot =
                    Some(scan::scan(&q.paths, &Default::default()).map_err(io::Error::other)?)
            }
            let index = snapshot.as_ref().unwrap();
            skipped = index.errors.len() as u64 + index.missed;
            for (path, error) in index.errors.iter().take(3) {
                eprintln!("strata: {}: {error}", path.display());
            }
            let elapsed = index.elapsed.as_secs_f64();
            if q.json {
                summary["files"] = index.files.into();
                summary["bytes"] = index.total().into();
                summary["scan_ms"] = json!(if reused { 0. } else { elapsed * 1000. });
                summary["reused"] = reused.into();
                if let Some(used) = index.startup_used() {
                    summary["volume_used_bytes"] = used.into();
                    if let Some(n) = index.system_and_data {
                        summary["system_and_data_bytes"] = n.into();
                        summary["outside_system_and_data_bytes"] = (used - n).into();
                    }
                    summary["used_minus_indexed_bytes"] =
                        json!(i128::from(used) - i128::from(index.total()));
                }
            } else {
                let total = bytes(index.total());
                writeln!(
                    out,
                    "{total} on disk   {} files   {elapsed:.3}s",
                    index.files
                )?;
            }
            if !q.json
                && q.command == "scan"
                && let Some(used) = index.startup_used()
            {
                writeln!(out, "{}", usage_note(index, used))?;
            }
            skipped += ranked(&q, index, out, &mut rows, &mut summary)?;
        }
    }
    if skipped != 0 {
        eprintln!("strata: partial results, {skipped} skipped");
    }
    if q.json {
        summary["skipped"] = skipped.into();
        summary["rows"] = rows.into();
        writeln!(out, "{summary}")?;
    }
    Ok(skipped == 0)
}

fn ranked(
    q: &Query,
    index: &Index,
    out: &mut impl Write,
    rows: &mut Vec<Value>,
    summary: &mut Value,
) -> std::io::Result<u64> {
    let limit = q
        .limit
        .unwrap_or(if q.command == "scan" { usize::MAX } else { 10 });
    let min = q.min.unwrap_or(0);
    let mut sorted: Vec<u32>;
    let ids = match q.command.as_str() {
        "categories" => {
            let mut kinds = scan::KINDS;
            kinds.sort_by_key(|&k| Reverse(index.totals[k as usize]));
            for k in kinds.into_iter().take(limit) {
                let size = index.totals[k as usize];
                if size == 0 || size < min {
                    break;
                }
                let category = k.style().0;
                if q.json {
                    rows.push(json!({"category": category, "bytes": size}));
                } else {
                    writeln!(out, "{:>10}   {category}", bytes(size))?;
                }
            }
            return Ok(0);
        }
        "duplicates" => {
            let start = std::time::Instant::now();
            let cache = if q.no_cache {
                Cache::default()
            } else {
                Cache::open(Default::default())
            };
            let (mut groups, failed) = duplicates::find(
                index.candidates(q.min.unwrap_or(1)..u64::MAX),
                |id| index.path(id),
                &cache,
                &Default::default(),
                &Default::default(),
            );
            let hits = cache.stats.reused.load(Relaxed);
            let read = cache.stats.bytes_read.load(Relaxed);
            let elapsed = start.elapsed().as_secs_f64();
            if q.json {
                summary["check_ms"] = json!(elapsed * 1000.);
                summary["cache_enabled"] = cache.enabled().into();
                summary["cache_hits"] = hits.into();
                summary["bytes_read"] = read.into();
            } else {
                writeln!(
                    out,
                    "{hits} cached   {} read   {} duplicate groups   {elapsed:.3}s",
                    bytes(read),
                    groups.len()
                )?;
            }
            groups.sort_unstable_by_key(|ids| Reverse(index[ids[0]].size));
            for ids in groups.into_iter().take(limit) {
                let size = index[ids[0]].size;
                let paths = ids
                    .iter()
                    .map(|&i| index.path(i).to_string_lossy().into_owned());
                if q.json {
                    rows.push(json!({"size_bytes": size, "paths": paths.collect::<Vec<_>>()}));
                } else {
                    writeln!(out, "{} copies of {}", ids.len(), bytes(size))?;
                    for path in paths {
                        writeln!(out, "  {path}")?;
                    }
                }
            }
            return Ok(failed);
        }
        "scan" => &index.roots,
        "top" => &index.highlights,
        "large" => &index.large,
        _ => {
            sorted = match q.command.as_str() {
                "cleanup" => index.suggestions.keys().copied().collect(),
                "worktrees" => index.worktrees.clone(),
                "projects" => [index.repos.as_slice(), &index.worktrees].concat(),
                _ => unreachable!(),
            };
            sorted.sort_unstable_by_key(|&id| Reverse(index[id].bytes));
            &sorted
        }
    };
    let before = q.older_than.map(scan::last_used_before);
    for id in ids
        .iter()
        .copied()
        .take_while(|&id| index[id].bytes >= min)
        .filter(|&i| index[i].idle_before(before))
        .take(limit)
    {
        let path = index.path(id);
        let node = &index[id];
        let project = index.projects.get(&id);
        let note = if q.command == "cleanup" {
            index.suggestions[&id]
        } else if let Some(p) = project {
            if p.worktree {
                "Git worktree"
            } else {
                "Git repository"
            }
        } else {
            ""
        };
        if q.json {
            let mut row = json!({
                "bytes": node.bytes, "path": path.to_string_lossy(), "last_used": node.last,
                "known_shared_bytes": index.shared.get(&id), "note": note
            });
            if let Some(p) = project {
                row["generated_bytes"] = p.generated_bytes.into();
                row["top_categories"] = p
                    .usage
                    .iter()
                    .map(|(kind, n)| json!({"category":kind.style().0, "bytes":n}))
                    .collect();
            }
            rows.push(row);
        } else {
            write!(out, "{:>10}   {}", bytes(node.bytes), path.display())?;
            if q.command != "scan" {
                write!(out, "   {}", age(node.last))?;
            }
            if !note.is_empty() {
                write!(out, "   {note}")?;
            }
            if let Some(p) = project {
                if p.generated_bytes > 0 {
                    write!(out, "   {} generated", bytes(p.generated_bytes))?;
                }
                for (kind, n) in &p.usage {
                    write!(out, "   {} {}", kind.style().0, bytes(*n))?;
                }
            }
            writeln!(out)?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn ranked_arguments() {
        let args = |s: &str| parse(s.split_whitespace().map(OsString::from));
        let q = args("--json top --limit 2 -- -one two").unwrap();
        assert_eq!(q.paths, [PathBuf::from("-one"), PathBuf::from("two")]);
        assert_eq!(q.limit, Some(2));
        assert!(q.json);
        for bad in [
            "top --limit 0",
            "scan --no-cache",
            "scan --min-bytes 1",
            "categories --older-than 7",
            "cleanup --older-than 0",
            "worktrees --older-than -7",
            "duplicates --older-than 10",
            "duplicates --min-bytes",
            "trash",
        ] {
            assert!(args(bad).is_err());
        }
    }

    #[test]
    fn query_reuses_one_scan_and_recovers_from_invalid_input() {
        let root = env::temp_dir().join(format!("strata-query-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("archive.zip"), b"content").unwrap();
        let mut out = vec![];
        let lines = br#"["scan"]
["top","--limit","0"]
["categories"]
["rescan"]
"#;
        assert!(!query(std::slice::from_ref(&root), &lines[..], &mut out).unwrap());
        let results: Vec<Value> = serde_json::Deserializer::from_slice(&out)
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(results[0]["files"], 1);
        assert!(results[1]["error"].is_string());
        assert_eq!(results[2]["reused"], true);
        assert_eq!(results[2]["rows"][0]["bytes"], results[0]["bytes"]);
        assert_eq!(results[3]["reused"], false);
        fs::remove_dir_all(root).unwrap()
    }

    #[test]
    fn filters_before_limit_and_reports_project_usage() {
        let root = env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("strata-ranked-{}", std::process::id()));
        let branch = root.join("branch");
        let packages = branch.join("node_modules");
        fs::create_dir_all(&packages).unwrap();
        fs::write(
            branch.join(".git"),
            b"gitdir: ../main/.git/worktrees/branch",
        )
        .unwrap();
        fs::write(packages.join("data"), vec![1; 65536]).unwrap();
        let old = root.join("old.zip");
        fs::write(&old, vec![2; 32768]).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(time).set_accessed(time))
            .unwrap();
        let lines = br#"["top","--older-than","14","--limit","1"]
["top","--older-than","14","--min-bytes","60000"]
["worktrees","--min-bytes","60000"]
["categories","--min-bytes","60000"]
["large"]
"#;
        let mut out = vec![];
        assert!(query(std::slice::from_ref(&root), &lines[..], &mut out).unwrap());
        let reports: Vec<Value> = serde_json::Deserializer::from_slice(&out)
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(reports[0]["rows"][0]["path"], old.to_str().unwrap());
        assert_eq!(reports[1]["rows"], json!([]));
        assert_eq!(reports[2]["rows"][0]["path"], branch.to_str().unwrap());
        assert!(reports[2].get("volume_used_bytes").is_none());
        assert_eq!(
            reports[2]["rows"][0]["generated_bytes"],
            reports[3]["rows"][0]["bytes"]
        );
        assert_eq!(reports[3]["rows"].as_array().unwrap().len(), 1);
        assert_eq!(
            reports[2]["rows"][0]["top_categories"][0],
            reports[3]["rows"][0]
        );
        assert_eq!(reports[3]["rows"][0]["category"], "Dependencies");
        assert_eq!(reports[4]["rows"], json!([]));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn duplicate_report_keeps_matches_when_a_root_is_missing() {
        let root = env::temp_dir().join(format!("strata-cli-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("one"), b"same").unwrap();
        fs::write(root.join("two"), b"same").unwrap();
        fs::write(root.join("three"), b"diff").unwrap();
        let mut out = vec![];
        let q = Query {
            command: "duplicates".into(),
            paths: vec![root.clone(), root.join("missing")],
            json: true,
            ..Default::default()
        };
        assert!(!report(q, &mut out, &mut None).unwrap());
        let data: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(data["skipped"], 1);
        assert_eq!(data["rows"][0]["paths"].as_array().unwrap().len(), 2);
        fs::remove_dir_all(&root).unwrap();
    }
}

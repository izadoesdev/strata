//! A made-up disk, so that pictures of the window show every kind of thing there is to find.
use crate::{
    advice::{Advice, Judge, Verdict, up_to},
    engine::{Judged, Matches},
    index::{BLOCK, DATA, Index, LISTED, Listing, Node, Type, short},
    kind::{self, Kind},
    known::{Signs, What},
    testing::find,
    text::unix_now,
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    hash::{BuildHasher, BuildHasherDefault, DefaultHasher},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const MB: u64 = 1_000_000;

/// Megabytes, days since it was changed, how many files, and where. A place that ends in a
/// slash is a folder that holds those files, next to whatever is listed inside it.
const PLACES: &str = "
14900 1 214000 /Applications/Xcode.app/
6480 12 9100 /Applications/Final Cut Pro.app/
2310 0 7200 /Applications/Docker.app/
1420 0 1900 /Applications/Google Chrome.app/
640 0 2100 /Applications/Figma.app/
512 41 3300 /Applications/Blender.app/
410 0 1200 /Applications/Slack.app/
9380 1 141000 /opt/homebrew/Cellar/
3390 9 38000 /Library/Developer/CommandLineTools/
2140 0 1 /private/var/vm/sleepimage
1870 0 5200 /private/var/db/
11240 20 412000 /System/Library/
46 1 1460 repo:~/Dev/atlas/
398 1 7100 ~/Dev/atlas/.git/
912 14 1 ~/Dev/atlas/.git/objects/pack/pack-1f0c9d.pack
5710 1 186000 ~/Dev/atlas/node_modules/
128 33 1 ~/Dev/atlas/node_modules/@next/swc-darwin-arm64/next-swc.darwin-arm64.node
2140 0 9100 ~/Dev/atlas/apps/web/.next/
64 40 210 ~/Dev/atlas/apps/web/public/
880 1 4100 ~/Dev/atlas/.turbo/cache/
45 24 1450 tree:~/Dev/atlas.worktrees/checkout-flow/
5690 24 185000 ~/Dev/atlas.worktrees/checkout-flow/node_modules/
128 33 1 ~/Dev/atlas.worktrees/checkout-flow/node_modules/@next/swc-darwin-arm64/next-swc.darwin-arm64.node
1930 24 8700 ~/Dev/atlas.worktrees/checkout-flow/apps/web/.next/
45 47 1440 tree:~/Dev/atlas.worktrees/billing-fix/
5520 47 181000 ~/Dev/atlas.worktrees/billing-fix/node_modules/
128 47 1 ~/Dev/atlas.worktrees/billing-fix/node_modules/@next/swc-darwin-arm64/next-swc.darwin-arm64.node
46 3 1470 tree:~/Dev/atlas.worktrees/search-rewrite/
5700 3 186000 ~/Dev/atlas.worktrees/search-rewrite/node_modules/
2010 3 8900 ~/Dev/atlas.worktrees/search-rewrite/apps/web/.next/
12 2 190 repo:~/Dev/ember/
214 2 3100 ~/Dev/ember/.git/
690 74 410 ~/Dev/ember/builds/ember-0.3.0/
702 61 412 ~/Dev/ember/builds/ember-0.3.1/
744 52 420 ~/Dev/ember/builds/ember-0.4.0/
751 45 421 ~/Dev/ember/builds/ember-0.4.1/
758 33 424 ~/Dev/ember/builds/ember-0.4.2/
790 19 431 ~/Dev/ember/builds/ember-0.5.0/
802 11 433 ~/Dev/ember/builds/ember-0.5.1/
815 2 436 ~/Dev/ember/builds/ember-0.5.2/
4900 2 61000 ~/Dev/ember/target/
7300 2 18 ~/Dev/ember/target/debug/incremental/
3100 38 22000 ~/Dev/ember/target/release/
310 6 2400 repo:~/Dev/pocket-synth/
1160 6 5400 ~/Dev/pocket-synth/.git/
88 71 640 repo:~/Dev/notebooks/
5230 71 48000 ~/Dev/notebooks/.venv/
218 71 1 ~/Dev/notebooks/.venv/lib/python3.13/site-packages/torch/lib/libtorch_cpu.dylib
8060 96 1 ~/Dev/notebooks/data/trips-2025.parquet
2260 96 1 ~/Dev/notebooks/data/trips-2025.duckdb
31200 5 164000 ~/Library/Developer/Xcode/DerivedData/
22700 40 98000 ~/Library/Developer/CoreSimulator/Devices/
3200 2 1400 ~/Library/Caches/Homebrew/
2900 19 2600 ~/Library/Caches/ms-playwright/
6100 0 88000 ~/Library/Caches/Google/
310 0 9100 ~/Library/Caches/
38400 0 1 ~/Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw
2350 0 21000 ~/Library/Application Support/Code/
1140 0 8200 ~/Library/Application Support/Slack/
420 0 3300 ~/Library/Logs/
4410 2 62000 ~/.cargo/registry/
3840 1 71000 ~/.bun/install/cache/
2630 52 39000 ~/.npm/_cacache/
2210 140 12000 ~/.gradle/caches/
42500 118 1 ~/.lmstudio/models/lmstudio-community/Llama-3.3-70B-Instruct-Q4_K_M.gguf
19800 9 1 ~/.lmstudio/models/lmstudio-community/Qwen3-32B-Q4_K_M.gguf
27300 150 940 ~/Movies/Launch film.fcpbundle/
6420 98 1 ~/Movies/Screen recordings/Product tour 2026-09-14.mov
48200 0 61000 ~/Pictures/Photos Library.photoslibrary/
6420 98 1 ~/Desktop/Product tour 2026-09-14.mov
3090 35 1 ~/Downloads/Xcode_26.2_Universal.xip
3090 34 1 ~/Downloads/Xcode_26.2_Universal (1).xip
3310 210 1 ~/Downloads/ubuntu-24.04.3-live-server-arm64.iso
2380 29 1 ~/Downloads/launch-assets.zip
1240 80 1 ~/Downloads/Blender-5.0.1-macos-arm64.dmg
640 3 310 ~/Downloads/
2380 29 1 ~/Documents/Launch/launch-assets.zip
1510 12 4200 ~/Documents/
8900 12 5300 ~/.Trash/
";

const COPIES: [&[&str]; 4] = [
    &[
        "Movies/Screen recordings/Product tour 2026-09-14.mov",
        "Desktop/Product tour 2026-09-14.mov",
    ],
    &[
        "Downloads/Xcode_26.2_Universal.xip",
        "Downloads/Xcode_26.2_Universal (1).xip",
    ],
    &[
        "Downloads/launch-assets.zip",
        "Documents/Launch/launch-assets.zip",
    ],
    &[
        "Dev/atlas/node_modules/@next/swc-darwin-arm64/next-swc.darwin-arm64.node",
        "Dev/atlas.worktrees/checkout-flow/node_modules/@next/swc-darwin-arm64/next-swc.darwin-arm64.node",
        "Dev/atlas.worktrees/billing-fix/node_modules/@next/swc-darwin-arm64/next-swc.darwin-arm64.node",
    ],
];

/// Something on the disk, by the name of everything inside it.
struct Item {
    inside: BTreeMap<String, Item>,
    ty: Type,
    what: What,
    bytes: u64,
    /// Days since it was changed.
    idle: u64,
    files: u64,
}

impl Item {
    fn new(ty: Type) -> Self {
        Self {
            inside: BTreeMap::new(),
            ty,
            what: What::NOTHING,
            bytes: 0,
            idle: 0,
            files: 1,
        }
    }
}

/// The startup disk of someone who writes code, and the files on it that are the same.
pub fn disk() -> (Arc<Index>, Arc<Matches>) {
    sample(PLACES)
}

/// The same after an empty folder came, so that most things have another id.
#[cfg(test)]
pub fn renumbered() -> (Arc<Index>, Arc<Matches>) {
    sample(&("0 0 0 /Applications/Empty/".to_owned() + PLACES))
}

/// The same after this went.
#[cfg(test)]
pub fn without(gone: &Path) -> (Arc<Index>, Arc<Matches>) {
    let gone = short(gone).to_str().unwrap().replace("Users/sam", "~");
    let left: Vec<_> = PLACES
        .lines()
        .filter(|line| !line.contains(&gone))
        .collect();
    sample(&left.join("\n"))
}

fn sample(places: &str) -> (Arc<Index>, Arc<Matches>) {
    let mut system = Item::new(Type::Folder);
    let mut data = Item::new(Type::Folder);
    for line in places.trim().lines() {
        let mut parts = line.splitn(4, ' ');
        let [megabytes, idle, files, place] = [(); 4].map(|()| parts.next().unwrap());
        let (what, place) = match place.split_once(':') {
            Some(("repo", place)) => (What::REPOSITORY, place),
            Some((_, place)) => (What::WORKTREE, place),
            None => (What::NOTHING, place),
        };
        let place = place.replace('~', "/Users/sam");
        let root = if place.starts_with("/System") {
            &mut system
        } else {
            &mut data
        };
        let mut item = root;
        for part in place.trim_matches('/').split('/') {
            let new = || Item::new(Type::Folder);
            item = item.inside.entry(part.to_owned()).or_insert_with(new);
        }
        item.what = what;
        if place.ends_with('/') {
            let small = || Item::new(Type::Small);
            item = item.inside.entry(String::new()).or_insert_with(small);
        } else {
            item.ty = Type::File;
        }
        item.bytes = megabytes.parse::<u64>().unwrap() * MB;
        item.idle = idle.parse().unwrap();
        item.files = files.parse().unwrap();
    }
    let mut index = build([("/", system), (DATA, data)]).finish();
    index.capacity = Some((994_660 * MB, 482_120 * MB));
    index.system_and_data = Some(498_300 * MB);
    let mut matches = Matches {
        min: 10 * MB,
        elapsed: Duration::from_millis(2350),
        ..Default::default()
    };
    for copies in COPIES {
        let place = |copy: &&str| find(&index, &Path::new("/Users/sam").join(copy));
        let ids: Vec<_> = copies.iter().map(place).collect();
        matches.extra += index.extra(&ids);
        matches.groups.insert(ids[0], ids);
    }
    (Arc::new(index), Arc::new(matches))
}

fn build(roots: [(&str, Item); 2]) -> Index {
    let mut index = Index {
        roots: vec![0, 1],
        devices: vec![1, 1],
        keep: LISTED,
        scanned: unix_now() - 40,
        elapsed: Duration::from_millis(21_400),
        ..Default::default()
    };
    for name in ["Mail", "Messages", "Safari"] {
        let path = Path::new(DATA).join("Users/sam/Library").join(name);
        let reason = "Protected by macOS";
        index.errors.push((path, reason.into()));
    }
    let mut next = 0;
    let mut waiting = VecDeque::new();
    for (id, (name, item)) in (0..).zip(roots) {
        waiting.push_back((name.to_owned(), item, id, PathBuf::new(), Kind::Other, true));
        next += 1;
    }
    while let Some((name, item, parent, folder, within, plain)) = waiting.pop_front() {
        let id = index.nodes.len() as u32;
        let path = folder.join(&name);
        let mut what = item.what;
        if item.ty == Type::Folder && what == What::NOTHING && plain {
            let beside = if name == "target" {
                Signs::ANY
            } else {
                Signs::default()
            };
            what = What::at(&path, beside);
        }
        let kind = match item.ty {
            Type::Folder if what.known().is_some() => what.known().unwrap().kind,
            _ if within != Kind::Other => within,
            Type::Folder => Kind::Other,
            Type::Small if folder.ends_with("Documents") => Kind::Documents,
            _ => kind::file(name.as_ref()),
        };
        // Checkouts of one project share their packages.
        let copied = item.ty == Type::File && kind == Kind::Packages;
        let changed = (unix_now() - item.idle * 86_400 - 1200) as u32;
        let first = next;
        next += item.inside.len() as u32;
        index.nodes.push(Node {
            bytes: item.bytes,
            amount: match item.ty {
                Type::Small => item.files,
                _ => item.bytes,
            },
            inode: BuildHasherDefault::<DefaultHasher>::default().hash_one(&path),
            parent,
            name: index.names.len() as u32,
            changed,
            created: if item.ty == Type::Folder {
                changed - 365 * 86_400
            } else {
                changed
            },
            copied: if copied {
                (item.bytes / BLOCK) as u32
            } else {
                0
            },
            children: (first, next),
            kind,
            ty: item.ty,
            what,
            unread: 0,
        });
        index.names.extend_from_slice(name.as_bytes());
        for (name, item) in item.inside {
            let plain = kind == Kind::Other || what.each();
            waiting.push_back((name, item, id, path.clone(), kind, plain));
        }
    }
    index
}

pub fn earlier() -> Arc<Index> {
    let places = PLACES
        .replace("38400 0 1", "17900 8 1")
        .replace("4900 2 61000", "2300 10 24000")
        .replace("6100 0 88000", "8100 10 95000")
        .replace(
            "8900 12 5300 ~/.Trash/",
            "8900 12 5300 ~/.Trash/\n9600 21 1 ~/Downloads/preview.mov",
        );
    sample(&places).0
}

/// What could go from this disk. Git would have to be there to say some of it.
pub fn judged(index: &Arc<Index>) -> Arc<Judged> {
    let id = |name: &str| find(index, &Path::new("/Users/sam").join(name));
    let listing = Listing::new(index.clone());
    let judge = Judge::new(&listing, None);
    let told = [
        "Library/Caches/Google",
        "Library/Caches/Homebrew",
        ".bun/install/cache",
        ".cargo/registry",
        ".gradle/caches",
        ".npm/_cacache",
        "Library/Developer/CoreSimulator/Devices",
        "Library/Containers/com.docker.docker/Data/vms",
        "Library/Caches/ms-playwright",
        "Downloads/Blender-5.0.1-macos-arm64.dmg",
        "Downloads/Xcode_26.2_Universal.xip",
    ];
    let mut advice: Vec<_> = told.map(|name| judge.one(id(name))).into();
    let mut say = |name: &str, verdict, why: &str, back: Option<&str>| {
        advice.push(Advice {
            back: back.map(Into::into),
            ..Advice::new(id(name), verdict, why)
        });
    };
    use Verdict::*;
    let [atlas, trees] = ["Dev/atlas", "Dev/atlas.worktrees"];
    for (tree, verdict, why) in [
        (
            "checkout-flow",
            Safe,
            "Unchanged for 24 days. Everything in it is in “main”.",
        ),
        (
            "billing-fix",
            Safe,
            "Unchanged for 47 days. Everything is committed, and “billing-fix” stays in the repository.",
        ),
        ("search-rewrite", OnlyCopy, "3 changes aren’t committed."),
    ] {
        let back = format!("git -C ~/{atlas} worktree add -f ~/{trees}/{tree} {tree}");
        let back = (verdict == Safe).then_some(&*back);
        say(&format!("{trees}/{tree}"), verdict, why, back);
    }
    let rested = "Project unchanged for 2 months.";
    let recent = "You worked on this project 2 days ago.";
    let today = "You worked on this project yesterday.";
    let install = Some("bun install");
    say("Dev/notebooks/.venv", Safe, rested, Some("uv sync"));
    say("Dev/ember/target", Check, recent, Some("cargo build"));
    say("Dev/atlas/apps/web/.next", Check, today, None);
    say("Dev/atlas/.turbo", Check, today, None);
    say("Dev/atlas/node_modules", Check, today, install);
    say(
        &format!("{trees}/search-rewrite/node_modules"),
        Check,
        "You worked on this project 3 days ago.",
        install,
    );
    for (newer, version) in (3..).zip(["0.4.2", "0.4.1", "0.4.0", "0.3.1", "0.3.0"]) {
        let why = format!("There are {newer} newer ones next to it.");
        advice.push(Advice {
            series: Some("builds/ember-*".into()),
            ..Advice::new(
                id(&format!("Dev/ember/builds/ember-{version}")),
                Unknown,
                &why,
            )
        });
    }
    weighed(&listing, advice)
}

/// A busy disk with local changes in many worktrees and few safe suggestions.
#[cfg(test)]
pub fn busy() -> (Arc<Index>, Arc<Matches>, Arc<Judged>) {
    use std::fmt::Write;
    let mut places = PLACES.to_owned();
    for i in 1..=60 {
        let tree = format!("~/Dev/atlas.worktrees/editor-layout-{i:02}");
        writeln!(places, "5280 1 1000 tree:{tree}/").unwrap();
        writeln!(places, "820 1 20000 {tree}/node_modules/").unwrap();
    }
    for i in 1..=77 {
        writeln!(places, "1300 31 860 ~/Dev/ember/releases/preview-{i:02}/").unwrap();
    }
    places.push_str("200 37 340 ~/Library/Caches/Orbit/");
    let (mut disk, copies) = sample(&places);
    let index = Arc::make_mut(&mut disk);
    index.capacity = Some((994_660 * MB, 26_000 * MB));
    index.system_and_data = Some(955_000 * MB);
    let mut advice = judged(&disk).advice.clone();
    advice.retain(|a| a.verdict != Verdict::Safe);
    let id = |path: &str| find(&disk, &Path::new("/Users/sam").join(path));
    advice.push(Advice::new(
        id("Library/Caches/Orbit"),
        Verdict::Safe,
        "Orbit can make this cache again.",
    ));
    advice.push(Advice::new(
        id("Dev/pocket-synth"),
        Verdict::OnlyCopy,
        "Two commits haven’t been pushed.",
    ));
    for i in 1..=60 {
        let tree = format!("Dev/atlas.worktrees/editor-layout-{i:02}");
        advice.push(Advice::new(
            id(&tree),
            Verdict::OnlyCopy,
            "Local changes aren’t committed.",
        ));
        advice.push(Advice::new(
            id(&format!("{tree}/node_modules")),
            Verdict::Check,
            "You worked on this project yesterday.",
        ));
    }
    for i in 1..=77 {
        advice.push(Advice {
            series: Some("releases/preview-*".into()),
            ..Advice::new(
                id(&format!("Dev/ember/releases/preview-{i:02}")),
                Verdict::Unknown,
                "Newer previews are available.",
            )
        });
    }
    let judged = weighed(&Listing::new(disk.clone()), advice);
    (disk, copies, judged)
}

/// A worktree that someone may still need, with something safe and another worktree inside it.
#[cfg(test)]
pub fn nested() -> (Arc<Index>, Arc<Matches>, Arc<Judged>) {
    let tree = "Dev/atlas.worktrees/search-rewrite";
    let inner = format!("900 3 20 tree:~/{tree}/.worktrees/idea/\n");
    let (index, copies) = sample(&(PLACES.to_owned() + &inner));
    let mut advice = judged(&index).advice.clone();
    let disk = Listing::new(index.clone());
    for advice in &mut advice {
        let path = disk.path(advice.id);
        if path.ends_with(tree) {
            advice.verdict = Verdict::Check;
        } else if path.parent().is_some_and(|around| around.ends_with(tree)) {
            advice.verdict = Verdict::Safe;
        }
    }
    let judged = weighed(&disk, advice);
    (index, copies, judged)
}

fn weighed(disk: &Listing, mut advice: Vec<Advice>) -> Arc<Judged> {
    advice.sort_by_key(|a| (a.verdict, disk[a.id].rank()));
    let known = up_to(Verdict::Check, &advice);
    let places: HashMap<u32, usize> = known.iter().map(|a| a.id).zip(0..).collect();
    let around = |a: &Advice| disk.above(a.id).find_map(|id| places.get(&id).copied());
    let around: Vec<_> = known.iter().map(around).collect();
    let all: Vec<_> = known
        .iter()
        .map(|a| disk[a.id].bytes - disk[a.id].copied())
        .collect();
    // What is in something else here isn't its own.
    let mut own = all.clone();
    for (inner, around) in around.iter().enumerate() {
        own[around.unwrap_or(inner)] -= around.map_or(0, |_| all[inner]);
    }
    let weights = serde_json::json!({ "own": own, "around": around, "together": [] });
    let weights = serde_json::from_value(weights).unwrap();
    Arc::new(Judged {
        advice,
        weights: Some(weights),
    })
}

use crate::{
    bulk::Reader,
    kind::{self, Kind},
};
use rayon::prelude::*;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::{CString, OsStr},
    fs,
    io::Read,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc,
    },
    time::{Duration, Instant},
};

const LARGE: u64 = 10_000_000;
const LEADERS: usize = 12;
pub const DATA: &str = "/System/Volumes/Data";
pub const KINDS: [Kind; 14] = {
    use Kind::*;
    [
        Builds, Packages, Git, Caches, Apps, Media, Archives, Documents, Disks, Trash, Models,
        Databases, Logs, Other,
    ]
};

pub fn last_used_before(days: u32) -> u32 {
    std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
        .saturating_sub(u64::from(days) * 86_400)
        .min(u32::MAX as u64) as u32
}

pub fn prepare() -> std::io::Result<()> {
    unsafe extern "C" {
        fn setiopolicy_np(kind: i32, scope: i32, policy: i32) -> i32;
    }
    // sys/resource.h: disable atime writes and dataless file materialization for this process.
    for policy in [2, 3] {
        if unsafe { setiopolicy_np(policy, 0, 1) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

fn volume_used(path: &Path) -> Option<u64> {
    unsafe extern "C" {
        fn volume_bytes(path: *const libc::c_char) -> u64;
    }
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let bytes = unsafe { volume_bytes(path.as_ptr()) };
    (bytes != u64::MAX).then_some(bytes)
}

pub fn capacity(path: &Path) -> Option<(u64, u64)> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::uninit();
    if unsafe { libc::statfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    let s = unsafe { stats.assume_init() };
    Some((s.f_blocks * s.f_bsize as u64, s.f_bavail * s.f_bsize as u64))
}

#[derive(Default)]
pub struct Progress {
    pub leaders: Mutex<Vec<(u64, PathBuf)>>,
    pub folders: Mutex<Folders>,
    pub cancel: AtomicBool,
    pub count: AtomicU64,
    pub candidates: AtomicU64,
    pub verified: Mutex<Vec<Vec<u32>>>,
    activity: AtomicU64,
    pub finished: AtomicBool,
    pub live: bool,
    pub totals: [AtomicU64; KINDS.len()],
}

#[derive(Default)]
pub struct Folders {
    pub worktrees: Arc<[(u64, PathBuf)]>,
    pub repos: Arc<[(u64, PathBuf)]>,
    pub cleanup: Arc<[(u64, PathBuf)]>,
}

impl Progress {
    pub fn live() -> Self {
        Self {
            live: true,
            ..Default::default()
        }
    }
}

impl Folders {
    pub fn largest(&self, files: &[(u64, PathBuf)]) -> Arc<[(u64, PathBuf)]> {
        let mut candidates: Vec<_> = [&*self.worktrees, &*self.repos, &*self.cleanup, files]
            .into_iter()
            .flat_map(|list| list.iter().take(LEADERS))
            .collect();
        candidates.sort_unstable_by_key(|(bytes, path)| {
            (std::cmp::Reverse(*bytes), path.as_os_str().len())
        });
        let mut rows: Vec<(u64, PathBuf)> = Vec::new();
        for (bytes, path) in candidates {
            if !rows
                .iter()
                .any(|(_, p)| path.starts_with(p) || p.starts_with(path))
            {
                rows.push((*bytes, path.clone()));
                if rows.len() == LEADERS {
                    break;
                }
            }
        }
        rows.into()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Type {
    Pending,
    Folder,
    File,
    Shared,
    Offline,
}

pub struct Node {
    pub bytes: u64,
    pub size: u64,
    pub inode: u64,
    pub incomplete: bool,
    pub parent: u32,
    name: u32,
    pub last: u32,
    pub children: std::ops::Range<u32>,
    pub kind: Kind,
    pub ty: Type,
}

impl Node {
    pub fn idle_before(&self, cutoff: Option<u32>) -> bool {
        cutoff.is_none_or(|t| self.last != 0 && self.last < t)
    }

    pub fn dir(&self) -> bool {
        matches!(self.ty, Type::Folder | Type::Pending)
    }
}

#[derive(Default)]
pub struct Project {
    pub usage: Vec<(Kind, u64)>,
    pub generated: Vec<u32>,
    pub generated_bytes: u64,
    pub worktree: bool,
}

#[derive(Default)]
pub struct Index {
    nodes: Vec<Node>,
    names: Vec<u8>,
    pub roots: Vec<u32>,
    devices: Vec<u32>,
    pub totals: [u64; KINDS.len()],
    pub by_kind: [Vec<u32>; KINDS.len()],
    pub exclusive: HashMap<u32, u64>,
    pub projects: HashMap<u32, Project>,
    pub shared: HashMap<u32, u64>,
    pub highlights: Vec<u32>,
    pub large: Vec<u32>,
    pub repos: Vec<u32>,
    pub worktrees: Vec<u32>,
    pub suggestions: HashMap<u32, &'static str>,
    pub errors: Vec<(PathBuf, String)>,
    pub missed: u64,
    pub stalled: usize,
    pub stopped: bool,
    pub elapsed: Duration,
    pub files: usize,
    pub capacity: Option<(u64, u64)>,
    pub system_and_data: Option<u64>,
}

impl std::ops::Index<u32> for Index {
    type Output = Node;
    fn index(&self, id: u32) -> &Node {
        &self.nodes[id as usize]
    }
}

impl Index {
    pub fn name(&self, id: u32) -> &OsStr {
        let end = self
            .nodes
            .get(id as usize + 1)
            .map_or(self.names.len(), |n| n.name as usize);
        OsStr::from_bytes(&self.names[self[id].name as usize..end])
    }

    pub fn path(&self, id: u32) -> PathBuf {
        let mut stack = vec![id];
        while let Some(&i) = stack.last() {
            if self[i].parent == i {
                break;
            }
            stack.push(self[i].parent);
        }
        stack.iter().rev().map(|&i| self.name(i)).collect()
    }

    pub fn device(&self, mut id: u32) -> u32 {
        while self[id].parent != id {
            id = self[id].parent;
        }
        // All roots are allocated before the first worker starts.
        self.devices[id as usize]
    }

    pub fn candidates(&self, sizes: std::ops::Range<u64>) -> Vec<(u64, u32)> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.ty == Type::File && n.size > 0 && sizes.contains(&n.size))
            .map(|(i, n)| (n.size, i as u32))
            .collect()
    }

    pub fn count(&self) -> usize {
        self.nodes.len()
    }
    // Only compare a startup disk scan. A project and its containing volume have different scopes.
    pub fn startup_used(&self) -> Option<u64> {
        let (capacity, free) = self.capacity?;
        self.roots
            .first()
            .filter(|&&i| self.name(i) == "/")
            .map(|_| capacity.saturating_sub(free))
    }

    pub fn total(&self) -> u64 {
        self.totals.iter().sum()
    }

    fn project(&self, root: u32, worktree: bool) -> Project {
        let mut project = Project {
            worktree,
            ..Default::default()
        };
        let mut usage = [0; KINDS.len()];
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            let node = &self[id];
            if node.kind == Kind::Other && node.dir() {
                pending.extend(node.children.clone())
            } else {
                usage[node.kind as usize] += node.bytes;
                // Keep general app caches, Trash and incomplete subtrees out of project cleanup.
                if node.dir()
                    && !node.incomplete
                    && node.bytes > 0
                    && self.suggestions.contains_key(&id)
                    && (matches!(node.kind, Kind::Builds | Kind::Packages)
                        || (node.kind == Kind::Caches
                            && !matches!(self.name(id).to_str(), Some("Caches" | ".cache"))))
                {
                    project.generated.push(id);
                    project.generated_bytes += node.bytes;
                }
            }
        }
        let mut ranked: Vec<_> = KINDS
            .into_iter()
            .zip(usage)
            .filter(|(_, n)| *n > 0)
            .collect();
        ranked.sort_unstable_by_key(|(_, n)| std::cmp::Reverse(*n));
        ranked.truncate(2);
        project.usage = ranked;
        project
    }

    fn folders(&self) -> Folders {
        let rows = |ids: &[u32]| {
            let mut rows: Vec<_> = ids
                .iter()
                .filter(|&&i| self[i].bytes > 0)
                .map(|&i| (self[i].bytes, self.path(i)))
                .collect();
            rows.sort_unstable_by_key(|r| std::cmp::Reverse(r.0));
            rows.into()
        };
        Folders {
            worktrees: rows(&self.worktrees),
            repos: rows(&self.repos),
            cleanup: rows(&self.suggestions.keys().copied().collect::<Vec<_>>()),
        }
    }

    fn finish(&mut self) {
        // Every parent precedes its children, even across scanner threads.
        for i in (0..self.nodes.len()).rev() {
            if self.nodes[i].ty == Type::Pending {
                self.nodes[i].incomplete = true;
                self.stalled += 1;
                self.errors.push((
                    self.path(i as u32),
                    if self.stopped {
                        "Scan ended before reading this folder."
                    } else {
                        "Read stalled. Check macOS access prompts and rescan."
                    }
                    .into(),
                ));
            }
            let n = &self.nodes[i];
            let id = i as u32;
            let parent = n.parent;
            let bytes = n.bytes;
            let last = n.last;
            let kind = n.kind;
            if !n.dir() {
                self.files += 1;
                if bytes >= LARGE {
                    self.large.push(id)
                }
            }
            if (parent == id || self[parent].kind == Kind::Other)
                && (!n.dir() || kind != Kind::Other)
            {
                self.totals[kind as usize] += bytes;
                if bytes > 0 {
                    self.by_kind[kind as usize].push(id)
                }
            }
            if parent != id {
                let incomplete = n.incomplete;
                let p = &mut self.nodes[parent as usize];
                p.incomplete |= incomplete;
                p.last = p.last.max(last);
            }
        }
        let bytes = |&i: &u32| std::cmp::Reverse(self.nodes[i as usize].bytes);
        self.by_kind
            .par_iter_mut()
            .for_each(|ids| ids.par_sort_unstable_by_key(bytes));
        self.large.sort_unstable_by_key(bytes);
        // Summarize only verified non-exclusive blocks. Small files were never queried.
        for (&file, &private) in &self.exclusive {
            let shared = self[file].bytes.saturating_sub(private);
            if shared == 0 {
                continue;
            }
            let mut id = file;
            while self[id].parent != id {
                id = self[id].parent;
                *self.shared.entry(id).or_default() += shared;
            }
        }
        let mut repos = std::mem::take(&mut self.repos);
        repos.retain(|&id| {
            self[id].children.clone().any(|child| {
                self[child].kind == Kind::Git
                    && (!self[child].dir()
                        || self[child].children.clone().any(|i| self.name(i) == "HEAD"))
            })
        });
        self.repos = repos;
        // Split the biggest containers down to projects and recognizable chunks of storage.
        self.projects = self
            .repos
            .par_iter()
            .map(|&id| (id, self.project(id, false)))
            .chain(
                self.worktrees
                    .par_iter()
                    .map(|&id| (id, self.project(id, true))),
            )
            .collect();
        let mut pending = self.roots.clone();
        while let Some(i) = pending.pop() {
            let n = &self[i];
            if n.bytes == 0 {
                continue;
            }
            if n.dir()
                && n.kind == Kind::Other
                && !self.projects.contains_key(&i)
                && (i == n.parent || n.bytes > self.total() / 22 || n.children.len() == 1)
            {
                pending.extend(n.children.clone());
            } else {
                self.highlights.push(i)
            }
        }
        self.highlights.sort_unstable_by_key(bytes);
        self.suggestions
            .retain(|&i, _| self.nodes[i as usize].bytes > 0);
        self.errors.sort_unstable();
    }
}

// The scan owns a flat arena. Only visible rows and hash candidates need absolute paths.
#[derive(Default)]
struct Batch {
    names: Vec<u8>,
    nodes: Vec<Node>,
    links: Vec<(usize, u64)>,
    directories: Vec<(usize, PathBuf, Kind)>,
    exclusive: Vec<(usize, u64)>,
}

thread_local! {static READER: RefCell<(Reader,Batch)> = RefCell::default();}

#[derive(Default)]
struct Builder {
    index: Index,
    links: HashSet<(u64, u64)>,
    too_large: bool,
    sealed: bool,
    deferred: Vec<Job>,
}

struct Job {
    path: PathBuf,
    id: u32,
    dev: u64,
    kind: Kind,
}

fn exclusive_size(path: &Path) -> Option<u64> {
    unsafe extern "C" {
        fn private_bytes(path: *const libc::c_char) -> u64;
    }
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let private = unsafe { private_bytes(path.as_ptr()) };
    (private != u64::MAX).then_some(private)
}

fn linked_worktree(path: &Path) -> bool {
    // A .git file can also be a submodule. Inspect just the pointer, never execute Git.
    let mut data = Vec::new();
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path.join(".git"))
    else {
        return false;
    };
    if !file.metadata().is_ok_and(|m| m.is_file())
        || file.take(4096).read_to_end(&mut data).is_err()
    {
        return false;
    }
    data.strip_prefix(b"gitdir: ").is_some_and(|dest| {
        Path::new(OsStr::from_bytes(dest.trim_ascii_end()))
            .parent()
            .is_some_and(|p| p.ends_with("worktrees"))
    })
}

// Only ordering changes. All selected roots and all non-cloud children are still queued.
fn may_prompt(path: &Path) -> bool {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(OsStr::to_str))
    else {
        return false;
    };
    if parent == Path::new(DATA) || parent == Path::new("/") {
        return name.starts_with('.') || matches!(name, "Library" | "private");
    }
    if parent.parent().is_some_and(|p| p.ends_with("Users")) {
        return matches!(
            name,
            "Desktop" | "Documents" | "Downloads" | "Movies" | "Music" | "Pictures" | ".Trash"
        );
    }
    if parent.ends_with("Library")
        && parent
            .parent()
            .and_then(Path::parent)
            .is_some_and(|p| p.ends_with("Users"))
    {
        return !matches!(
            name,
            "Developer" | "Application Support" | "Caches" | "Logs" | "pnpm"
        );
    }
    (parent.ends_with("Library/Application Support") || parent.ends_with("Library/Caches"))
        && (name.starts_with("com.apple.")
            || matches!(
                name,
                "AddressBook" | "CallHistoryDB" | "MobileSync" | "CloudDocs"
            ))
}

fn walk<'a>(
    scope: &rayon::Scope<'a>,
    builder: &'a Mutex<Builder>,
    progress: &'a Progress,
    job: Job,
) {
    if progress.cancel.load(Relaxed) || progress.finished.load(Relaxed) {
        return;
    }
    let Job {
        path,
        id,
        dev,
        kind,
    } = job;
    READER.with_borrow_mut(|(reader, b)| {
        let mut cargo = false;
        let mut unity_assets = false;
        let mut project_settings = false;
        let mut git = None;
        let mut totals = [0u64; KINDS.len()];
        let result = reader.read(&path, |e| {
            let i = b.nodes.len();
            if i.is_multiple_of(4096) {
                progress.activity.fetch_add(1, Relaxed);
            }
            if e.dir && e.name == "Assets" {
                unity_assets = true
            }
            if e.dir && e.name == "ProjectSettings" {
                project_settings = true
            }
            if e.name == "Cargo.toml" && !e.dir {
                cargo = true
            }
            if e.name == ".git" && !e.offline {
                git = Some(e.dir)
            }
            let mut node = Node {
                bytes: if e.dir { 0 } else { e.allocated },
                size: e.size,
                inode: e.inode,
                incomplete: e.offline,
                parent: id,
                name: b.names.len() as u32,
                last: e
                    .modified
                    .max(if e.dir { 0 } else { e.accessed })
                    .clamp(0, u32::MAX as i64) as u32,
                children: 0..0,
                kind,
                ty: if e.dir {
                    Type::Pending
                } else if e.offline {
                    Type::Offline
                } else {
                    Type::File
                },
            };
            if e.dir {
                if !e.offline {
                    b.directories.push((i, path.join(e.name), kind));
                } else {
                    node.ty = Type::Offline
                }
            } else {
                if kind == Kind::Other {
                    node.kind = kind::file(e.name)
                }
                if e.allocated >= LARGE
                    && !e.offline
                    && let Some(size) = exclusive_size(&path.join(e.name))
                {
                    b.exclusive.push((i, size));
                }
                if progress.live && e.allocated >= 100_000_000 {
                    let mut leaders = progress.leaders.lock().unwrap();
                    if leaders.len() < LEADERS || leaders[LEADERS - 1].0 < e.allocated {
                        leaders.push((e.allocated, path.join(e.name)));
                        leaders.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
                        leaders.truncate(LEADERS);
                    }
                }
                if e.links > 1 {
                    b.links.push((i, e.inode))
                }
                totals[node.kind as usize] += node.bytes;
            }
            b.names.extend_from_slice(e.name.as_bytes());
            b.nodes.push(node);
        });
        let worktree = git == Some(false) && linked_worktree(&path);
        for (i, p, child_kind) in &mut b.directories {
            if kind == Kind::Other {
                *child_kind = if unity_assets && project_settings && p.ends_with("Library") {
                    Kind::Builds
                } else {
                    kind::folder(p, cargo).unwrap_or(Kind::Other)
                };
                b.nodes[*i].kind = *child_kind;
            }
        }
        let mut state = builder.lock().unwrap();
        if state.sealed || state.too_large {
            return;
        }
        let start = state.index.nodes.len();
        let offset = state.index.names.len();
        if start + b.nodes.len() > u32::MAX as usize || offset + b.names.len() > u32::MAX as usize {
            state.too_large = true;
            return;
        }
        for (i, ino) in b.links.drain(..) {
            if !state.links.insert((dev, ino)) {
                let n = &mut b.nodes[i];
                totals[n.kind as usize] -= n.bytes;
                n.bytes = 0;
                n.ty = Type::Shared;
            }
        }
        let index = &mut state.index;
        // Roll up each directory batch once, so folder sizes are usable during the walk.
        let bytes: u64 = totals.iter().sum();
        if bytes > 0 {
            let mut current = id;
            loop {
                let node = &mut index.nodes[current as usize];
                node.bytes += bytes;
                if node.parent == current {
                    break;
                }
                current = node.parent;
            }
        }
        index.nodes[id as usize].ty = Type::Folder;
        if git.is_some() && kind == Kind::Other {
            if worktree {
                index.worktrees.push(id)
            } else {
                index.repos.push(id)
            }
        }
        index.nodes[id as usize].incomplete = !matches!(result, Ok(0));
        match result {
            Err(e) => index.errors.push((path, e.to_string())),
            Ok(missed) => index.missed += missed,
        }
        for n in &mut b.nodes {
            n.name += offset as u32;
        }
        let count = b.nodes.len();
        index.nodes[id as usize].children = start as u32..(start + count) as u32;
        index.nodes.append(&mut b.nodes);
        index.names.append(&mut b.names);
        for (i, bytes) in b.exclusive.drain(..) {
            let file = (start + i) as u32;
            if index[file].ty == Type::File {
                index.exclusive.insert(file, bytes);
            }
        }
        if kind == Kind::Other {
            for (i, p, k) in &b.directories {
                if let Some(reason) = kind::suggestion(p, *k) {
                    index.suggestions.insert((start + i) as u32, reason);
                }
            }
        }
        if !b.directories.is_empty() && matches!(kind, Kind::Other | Kind::Caches) {
            b.directories.retain_mut(|(i, p, k)| {
                if !may_prompt(p) {
                    return true;
                }
                state.deferred.push(Job {
                    path: std::mem::take(p),
                    id: (start + *i) as u32,
                    dev,
                    kind: *k,
                });
                false
            });
        }
        drop(state);
        for (i, path, kind) in b.directories.drain(..) {
            let job = Job {
                path,
                id: (start + i) as u32,
                dev,
                kind,
            };
            scope.spawn(move |s| walk(s, builder, progress, job));
        }
        progress.count.fetch_add(count as u64, Relaxed);
        progress.activity.fetch_add(1, Relaxed);
        for (i, n) in totals.into_iter().enumerate() {
            if n > 0 {
                progress.totals[i].fetch_add(n, Relaxed);
            }
        }
    })
}

pub fn scan(paths: &[PathBuf], progress: &Arc<Progress>) -> Result<Index, String> {
    let start = Instant::now();
    let mut state = Builder::default();
    let index = &mut state.index;
    let mut roots = vec![];
    for path in paths {
        match path
            .canonicalize()
            .and_then(|p| fs::metadata(&p).map(|m| (p, m)))
        {
            Ok((p, m)) if m.is_dir() => {
                roots.push((p.clone(), m.dev()));
                if p == Path::new("/")
                    && let Ok(data) = fs::metadata(DATA)
                {
                    roots.push((PathBuf::from(DATA), data.dev()));
                }
            }
            Ok(_) => index
                .errors
                .push((path.clone(), "Choose a folder or a drive".into())),
            Err(e) => index.errors.push((path.clone(), e.to_string())),
        }
    }
    // macOS exposes the same folders under both /Users and /System/Volumes/Data/Users.
    if roots.len() > 1 && roots.iter().any(|(p, _)| p.starts_with(DATA)) {
        for (path, dev) in &mut roots {
            if path.starts_with(DATA) || path == Path::new("/") {
                continue;
            }
            let alias = Path::new(DATA).join(path.strip_prefix("/").unwrap());
            if let Ok(m) = alias.metadata()
                && m.dev() == *dev
                && path.metadata().is_ok_and(|orig| m.ino() == orig.ino())
            {
                *path = alias;
            }
        }
    }
    roots.sort_by_key(|(p, _)| p.as_os_str().len());
    let mut jobs: Vec<Job> = vec![];
    for (path, dev) in roots {
        if jobs.iter().any(|j| {
            j.dev == dev
                && path.starts_with(&j.path)
                && !(path == Path::new(DATA) && j.path == Path::new("/"))
        }) {
            continue;
        }
        let id = index.nodes.len() as u32;
        let kind = kind::folder(
            &path,
            path.ends_with("target") && path.with_file_name("Cargo.toml").is_file(),
        )
        .unwrap_or(Kind::Other);
        index.roots.push(id);
        index.devices.push(dev as u32);
        index.nodes.push(Node {
            parent: id,
            bytes: 0,
            size: 0,
            inode: 0,
            incomplete: false,
            children: 0..0,
            ty: Type::Pending,
            last: 0,
            kind,
            name: index.names.len() as u32,
        });
        index.names.extend_from_slice(path.as_os_str().as_bytes());
        if let Some(reason) = kind::suggestion(&path, kind) {
            index.suggestions.insert(id, reason);
        }
        jobs.push(Job {
            path,
            id,
            dev,
            kind,
        });
    }
    if jobs
        .first()
        .is_some_and(|j| jobs.iter().all(|k| k.dev == j.dev))
    {
        index.capacity = capacity(&jobs[0].path);
        if let [system, data] = jobs.as_slice()
            && system.path == Path::new("/")
            && data.path == Path::new(DATA)
            && let Some(used) = index.startup_used()
        {
            index.system_and_data = volume_used(&system.path)
                .zip(volume_used(&data.path))
                .and_then(|(a, b)| a.checked_add(b))
                .filter(|&n| n <= used);
        }
    }
    // A macOS privacy prompt can suspend open(2) indefinitely. Publish a partial index
    // when all workers stall, retaining every unfinished directory for the skipped list.
    let builder = Arc::new(Mutex::new(state));
    let (done, rx) = mpsc::channel();
    let workers = rayon::ThreadPoolBuilder::new()
        .build()
        .map_err(|e| e.to_string())?;
    let mut last = 0;
    let mut since = Instant::now();
    let mut publish = start;
    let mut pending = 0;
    while !progress.cancel.load(Relaxed) && !progress.finished.load(Relaxed) {
        if !jobs.is_empty() {
            let work = builder.clone();
            let signal = progress.clone();
            let done = done.clone();
            let batch = std::mem::take(&mut jobs);
            pending += 1;
            workers.spawn(move || {
                rayon::scope(|scope| {
                    for job in batch {
                        let (b, signal) = (&work, &signal);
                        scope.spawn(move |s| walk(s, b, signal, job));
                    }
                });
                done.send(()).ok();
            });
        }
        if pending == 0 {
            break;
        }
        if rx.recv_timeout(Duration::from_millis(100)).is_ok() {
            pending -= 1;
        }
        let activity = progress.activity.load(Relaxed);
        if activity != last {
            last = activity;
            since = Instant::now();
            if progress.live && since >= publish {
                let folders = builder.lock().unwrap().index.folders();
                *progress.folders.lock().unwrap() = folders;
                publish = since + Duration::from_millis(600);
            }
        }
        // A single blocked worker shouldn't hold up the next batch.
        if pending == 0 || since.elapsed() >= Duration::from_millis(400) {
            jobs = std::mem::take(&mut builder.lock().unwrap().deferred);
        }
        if since.elapsed() >= Duration::from_secs(4) {
            break;
        }
    }
    let stopped = progress.finished.swap(true, Relaxed);
    let mut locked = builder.lock().unwrap();
    let state = std::mem::take(&mut *locked);
    locked.sealed = true;
    drop(locked);
    drop(workers);
    if state.too_large {
        return Err("Index limit reached. Scan a smaller folder.".into());
    }
    if progress.cancel.load(Relaxed) {
        return Err("Scan stopped".into());
    }
    drop(state.links);
    let mut index = state.index;
    index.stopped = stopped;
    index.finish();
    index.elapsed = start.elapsed();
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn finish_early_keeps_a_partial_index_instead_of_cancelling() {
        let root = std::env::current_dir().unwrap();
        let progress = Arc::new(Progress::live());
        progress.finished.store(true, Relaxed);
        let index = scan(std::slice::from_ref(&root), &progress).unwrap();
        assert!(index.stopped && index[index.roots[0]].incomplete);
        assert_eq!(index.stalled, 1);
        assert_eq!(index.errors[0].0, root.canonicalize().unwrap());
    }

    #[test]
    fn delayed_folders_are_counted_and_updated() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("strata-delayed-{}", std::process::id()));
        let docs = root.join("Users/tester/Documents");
        let cache = root.join("Users/tester/Library/Caches/com.apple.example");
        fs::create_dir_all(&docs).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::write(docs.join("note"), b"notes").unwrap();
        fs::write(cache.join("part"), vec![1; 16384]).unwrap();
        let inspect = || scan(std::slice::from_ref(&root), &Arc::default()).unwrap();
        let first = inspect();
        assert_eq!(first.files, 2);
        assert!(first.errors.is_empty());
        assert_eq!(first.total(), first[first.roots[0]].bytes);
        assert_eq!(first.total(), inspect().total());
        fs::remove_file(cache.join("part")).unwrap();
        let next = inspect();
        assert_eq!(next.files, 1);
        assert!(next.total() < first.total());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn overlapping_roots_hard_links_projects_and_recovery() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("strata-scan-{}", std::process::id()));
        let repo = root.join("first/repo");
        let checkout = root.join("second/branch");
        let build = repo.join("target/debug");
        let package = checkout.join("node_modules/dep");
        for p in [
            repo.join(".git"),
            build.clone(),
            package.clone(),
            checkout.join("submodule"),
        ] {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(repo.join("Cargo.toml"), b"[package]").unwrap();
        fs::write(repo.join(".git/HEAD"), b"ref: refs/heads/main").unwrap();
        fs::write(
            checkout.join(".git"),
            b"gitdir: ../../repo/.git/worktrees/branch\n",
        )
        .unwrap();
        fs::write(
            checkout.join("submodule/.git"),
            b"gitdir: ../.git/modules/lib\n",
        )
        .unwrap();
        let contents = vec![4; 32768];
        fs::write(build.join("tool"), &contents).unwrap();
        fs::write(package.join("dup"), &contents).unwrap();
        fs::hard_link(build.join("tool"), build.join("tool-link")).unwrap();
        symlink(&root, repo.join("loop")).unwrap();
        let missing = root.join("missing");
        let paths = [
            checkout.clone(),
            repo.clone(),
            build,
            checkout.clone(),
            missing.clone(),
        ];
        let s = scan(&paths, &Arc::default()).unwrap();
        let alias = Path::new(DATA).join(root.strip_prefix("/").unwrap());
        if alias.is_dir() && !root.starts_with(DATA) {
            let combined = scan(&[repo.clone(), alias], &Arc::default()).unwrap();
            assert_eq!(combined.roots.len(), 1);
            assert_eq!(combined.total(), s.total());
        }
        assert_eq!(s.roots.len(), 2);
        assert_eq!(s.errors[0].0, missing);
        assert_eq!(s.files, 7);
        assert!(s.repos.iter().any(|&i| s.path(i) == repo));
        assert_eq!(s.worktrees.len(), 1);
        let project = &s.projects[&s.worktrees[0]];
        assert!(project.worktree);
        assert_eq!(project.usage[0].0, Kind::Packages);
        assert_eq!(project.generated.len(), 1);
        assert_eq!(s.path(project.generated[0]), checkout.join("node_modules"));
        let folders = s.folders();
        assert_eq!(
            folders.worktrees[0],
            (s[s.worktrees[0]].bytes, checkout.clone())
        );
        assert_eq!(folders.cleanup.len(), 2);
        let largest = folders.largest(&[(100, checkout.join("node_modules/dep/dup"))]);
        assert_eq!(largest.len(), 2);
        assert_eq!(largest.iter().map(|r| r.0).sum::<u64>(), s.total());
        assert_eq!(s.path(s.worktrees[0]), checkout);
        assert_eq!(s.suggestions.len(), 2);
        assert!(
            s.suggestions
                .keys()
                .all(|&id| matches!(s[id].kind, Kind::Builds | Kind::Packages))
        );
        assert_eq!(s.total(), s.roots.iter().map(|&i| s[i].bytes).sum::<u64>());
        assert_eq!(
            s.total(),
            s.highlights.iter().map(|&i| s[i].bytes).sum::<u64>()
        );
        let files = s.candidates(30000..u64::MAX);
        assert_eq!(files.len(), 2);
        let (groups, skips) = crate::duplicates::find(
            files,
            |i| s.path(i),
            &Default::default(),
            &AtomicBool::default(),
            &AtomicU64::default(),
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(skips, 0);
        fs::create_dir(&missing).unwrap();
        let cancelled = Arc::<Progress>::default();
        cancelled.cancel.store(true, Relaxed);
        assert!(scan(&paths, &cancelled).is_err());
        let recovered = scan(&paths, &Arc::default()).unwrap();
        assert!(recovered.errors.is_empty());
        assert_eq!(recovered.total(), s.total());
        fs::remove_dir_all(root).unwrap();
    }
}

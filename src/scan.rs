//! Reads the disk: everything at first, then only the folders that changed.
use crate::{
    index::{BLOCK, DATA, ELSEWHERE, GONE, Index, LISTED, Node, Small, Type, UNREAD, name, short},
    kind::{self, KINDS, Kind},
    known::{Signs, What},
    mac::{self, bulk::Reader},
    text::unix_now,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs,
    io::{self, ErrorKind, Read},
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

/// Threads that read folders mostly wait for macOS, so this many also help a Mac with fewer cores.
/// More of them wait for each other, and use twice the processor time to finish a little later.
const THREADS: usize = 10;
/// How many files and folders to list one by one before counting small files together.
const ROOM: usize = 250_000;

/// What a scan needs to know about something in a folder.
pub struct Entry<'a> {
    pub name: &'a OsStr,
    pub dir: bool,
    pub allocated: u64,
    pub size: u64,
    pub inode: u64,
    pub links: u32,
    pub created: i64,
    pub modified: i64,
    /// Its contents are in the cloud.
    pub offline: bool,
    /// The file that this started as a copy of, or this one itself.
    pub clone: u64,
    /// How many files share all of this one's space, with this one. Only when that was asked.
    pub copies: u32,
    /// Whether others may use some of its space. Only when that was asked.
    pub partly: bool,
}

/// A folder whose contents changed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Change {
    pub path: PathBuf,
    /// Anything further inside may have changed too.
    pub deep: bool,
}

/// How a scan is going, and how to end it.
#[derive(Default)]
pub struct Progress {
    /// Stop, and throw away what was read.
    pub cancel: AtomicBool,
    /// Stop, and use what was read.
    pub finish: AtomicBool,
    /// Files and folders seen so far.
    pub items: AtomicU64,
    /// Give way to whatever else the Mac is doing.
    pub background: bool,
    /// Told about a folder that answers after the scan gave up on it, usually because someone
    /// has just allowed it in a macOS prompt.
    pub late: Option<Box<dyn Fn(PathBuf) + Send + Sync>>,
}

impl Progress {
    fn stopped(&self) -> bool {
        self.cancel.load(Relaxed) || self.finish.load(Relaxed)
    }
}

/// Reads everything under `paths`, and lists files of at least `keep` bytes one by one. Without
/// `keep` that is every file, unless there are too many. `publish` gets what is known so far
/// about once a second.
pub fn scan(
    paths: &[PathBuf],
    keep: Option<u64>,
    progress: &Arc<Progress>,
    publish: Option<&dyn Fn(Index)>,
) -> Result<Index, String> {
    let start = Instant::now();
    let mut index = Index {
        scanned: unix_now(),
        event: mac::watch::now(),
        ..Default::default()
    };
    let roots = roots(paths, &mut index.errors);
    let whole = roots.iter().any(|root| root.path == Path::new(DATA));
    index.keep = keep.unwrap_or(if whole { LISTED } else { 0 });
    let mut jobs = vec![];
    for root in roots {
        let Root {
            path,
            device,
            inode,
        } = root;
        let what = What::of(&path);
        let id = index.nodes.len() as u32;
        if mac::watch::log_id(device).is_none() {
            index.event = 0;
        }
        index.nodes.push(Node {
            bytes: 0,
            amount: 0,
            inode,
            parent: id,
            name: index.names.len() as u32,
            changed: 0,
            created: 0,
            copied: 0,
            children: (0, 0),
            kind: what.known().map_or(Kind::Other, |known| known.kind),
            ty: Type::Pending,
            what,
            unread: 0,
        });
        index.names.extend_from_slice(path.as_os_str().as_bytes());
        index.roots.push(id);
        index.devices.push(device);
        jobs.push(index.job(id, path));
    }
    let room = if keep.is_none() { ROOM } else { usize::MAX };
    let mut index = walk(index, jobs, room, progress, publish)?;
    index.elapsed = start.elapsed();
    Ok(index)
}

/// Brings `old` up to date by reading only the folders that changed. `None` when none of them
/// are part of it.
pub fn refresh(
    old: &Index,
    changes: impl IntoIterator<Item = Change>,
    progress: &Arc<Progress>,
) -> Result<Option<Index>, String> {
    let Some(new) = read_again(old, changes, progress)? else {
        return Ok(None);
    };
    let more = recount(old, &new);
    let again = read_again(&new, more, progress)?;
    Ok(Some(again.unwrap_or(new)))
}

/// Unchanged folders with another name for a file that was counted in one that changed, or is
/// now. Every file has to count exactly once.
fn recount(old: &Index, new: &Index) -> Vec<Change> {
    // The device of each such file, and the folder that counts it now, if there is one.
    let mut links = HashMap::new();
    for (link, &owner) in &new.links {
        if !old.links.contains_key(link) {
            links.insert(link.1, (link.0, Some(owner)));
        }
    }
    for link in old.links.keys() {
        if !new.links.contains_key(link) {
            links.insert(link.1, (link.0, None));
        }
    }
    if links.is_empty() {
        return vec![];
    }
    let mut folders = HashSet::new();
    let mut listed = HashSet::new();
    let files = new.nodes.iter();
    for file in files.filter(|n| matches!(n.ty, Type::File | Type::Linked)) {
        let Some((_, owner)) = links.get(&file.inode) else {
            continue;
        };
        let counted = file.ty == Type::File;
        if owner.map_or(!counted, |owner| counted && owner != new[file.parent].inode) {
            folders.insert(file.parent);
        }
        listed.insert(file.inode);
    }
    // Only macOS can find the small ones. It knows one name for each.
    for (inode, (device, owner)) in links {
        let root = new.devices.iter().position(|&on| on == device);
        if let Some(root) = root.filter(|_| !listed.contains(&inode))
            && let Some(file) = mac::name(&new.path(root as u32), inode)
            && let Some((folder, true)) = file.parent().and_then(|path| new.locate(path))
            && owner != Some(new[folder].inode)
        {
            folders.insert(folder);
        }
    }
    let change = |id| Change {
        path: new.path(id),
        deep: false,
    };
    folders.into_iter().map(change).collect()
}

fn read_again(
    old: &Index,
    changes: impl IntoIterator<Item = Change>,
    progress: &Arc<Progress>,
) -> Result<Option<Index>, String> {
    let mut update = Update::new(old);
    for change in changes {
        let Some((id, exact)) = old.locate(&change.path) else {
            // Somewhere in a folder around these places, macOS lost track.
            let inside =
                |&&root: &&u32| short(Path::new(old.name(root))).starts_with(short(&change.path));
            if change.deep {
                let roots = old.roots.iter().filter(inside);
                update.changed.extend(roots.map(|&root| (root, true)));
            }
            continue;
        };
        if !exact {
            match change.path.symlink_metadata() {
                // Another drive, which isn't part of this.
                Ok(info) if info.dev() as u32 != old.device(id) => continue,
                Ok(_) => update.unknown.push(change.path),
                // The folder it was in says so too, unless it only moved on.
                Err(_) => {
                    update.lost = true;
                    continue;
                }
            }
        }
        *update.changed.entry(id).or_default() |= change.deep && exact;
        // What is in .git decides whether the folder around it is a repository.
        if old.name(id) == ".git" {
            update.changed.entry(old[id].parent).or_default();
        }
    }
    if update.changed.is_empty() {
        return Ok(None);
    }
    let (index, jobs) = update.run(&progress.items);
    walk(index, jobs, ROOM, progress, None).map(Some)
}

/// Lists the files that the index only counts in one folder.
pub fn small_files(index: &Index, folder: u32) -> io::Result<Small> {
    let mut small = Small {
        folder,
        ..Default::default()
    };
    for folder in index.volumes(folder) {
        let mut batch = Batch::default();
        let items = AtomicU64::default();
        let job = index.job(folder, index.path(folder));
        batch.read(&mut Reader::default(), &job, 0, &items)?;
        let (device, owner) = (index.device(folder), index[folder].inode);
        batch.count_once(|inode| {
            index
                .links
                .get(&(device, inode))
                .is_none_or(|&o| o == owner)
        });
        for (i, node) in batch.nodes.iter().enumerate() {
            let name = name(&batch.nodes, &batch.names, i);
            let listed = job.lists(name, node.length(), node.bytes, index.keep);
            if !node.dir() && node.ty != Type::Offline && !listed {
                small.nodes.push(Node {
                    parent: folder,
                    name: small.names.len() as u32,
                    ..*node
                });
                small.names.extend_from_slice(name.as_bytes());
            }
        }
    }
    Ok(small)
}

/// A folder or drive to scan.
pub struct Root {
    pub path: PathBuf,
    pub device: u32,
    pub inode: u64,
}

/// What to scan for these paths, without any that are inside another.
pub fn roots(paths: &[PathBuf], errors: &mut Vec<(PathBuf, String)>) -> Vec<Root> {
    let root = |path: PathBuf, info: &fs::Metadata| Root {
        path,
        device: info.dev() as u32,
        inode: info.ino(),
    };
    let mut found = vec![];
    for path in paths {
        let real = path.canonicalize();
        match real.and_then(|real| fs::metadata(&real).map(|info| (real, info))) {
            Ok((real, info)) if info.is_dir() => {
                if real == Path::new("/")
                    && let Ok(data) = fs::metadata(DATA)
                {
                    found.push(root(DATA.into(), &data));
                }
                found.push(root(real, &info));
            }
            Ok(_) => errors.push((path.clone(), "Choose a folder or a drive".into())),
            Err(e) => errors.push((path.clone(), e.to_string())),
        }
    }
    // macOS shows the same folders as /Users and /System/Volumes/Data/Users.
    if found.len() > 1 && found.iter().any(|root| root.path.starts_with(DATA)) {
        for root in &mut found {
            if root.path.starts_with(DATA) || root.path == Path::new("/") {
                continue;
            }
            let alias = Path::new(DATA).join(root.path.strip_prefix("/").unwrap_or(&root.path));
            if let Ok(info) = alias.metadata()
                && (info.dev() as u32, info.ino()) == (root.device, root.inode)
            {
                root.path = alias;
            }
        }
    }
    found.sort_by_key(|root| root.path.as_os_str().len());
    let mut roots: Vec<Root> = vec![];
    for new in found {
        let around = |root: &Root| {
            let both_volumes = new.path == Path::new(DATA) && root.path == Path::new("/");
            root.device == new.device && new.path.starts_with(&root.path) && !both_volumes
        };
        if !roots.iter().any(around) {
            roots.push(new);
        }
    }
    roots
}

/// A folder to read, and its place in the index.
struct Job {
    path: PathBuf,
    id: u32,
    device: u32,
    /// What it is, going by its name.
    what: What,
    kind: Kind,
}

impl Job {
    /// Whether the index has a file by itself, and doesn't only count it with others.
    fn lists(&self, name: &OsStr, size: u64, allocated: u64, keep: u64) -> bool {
        // Someone can work in a checkout that a tool made, and this is how to find it.
        let hidden = self.kind != Kind::Other && name == ".git";
        size >= keep || allocated >= keep || hidden
    }
}

impl Index {
    fn job(&self, id: u32, path: PathBuf) -> Job {
        let node = &self[id];
        // What it holds may have changed, so that has to be found out again.
        let named = !node.what.known().is_some_and(|known| known.by_contents());
        Job {
            path,
            id,
            device: self.device(id),
            what: if named { node.what } else { What::NOTHING },
            kind: if named { node.kind } else { Kind::Other },
        }
    }
}

/// What one folder holds.
#[derive(Default)]
struct Batch {
    nodes: Vec<Node>,
    names: Vec<u8>,
    folders: Vec<(usize, PathBuf)>,
    /// Files with several names: where each is counted here, its inode and the space it uses.
    links: Vec<(Place, u64, u64)>,
    /// Some of those are counted in another folder.
    elsewhere: bool,
    /// What the folder itself is.
    what: What,
    kind: Kind,
}

#[derive(Clone, Copy)]
enum Place {
    Listed(usize),
    Small(Kind),
}

impl Batch {
    /// Reads a folder. Returns how many of its files couldn't be read.
    fn read(
        &mut self,
        reader: &mut Reader,
        job: &Job,
        keep: u64,
        items: &AtomicU64,
    ) -> io::Result<u64> {
        self.nodes.clear();
        self.names.clear();
        self.folders.clear();
        self.links.clear();
        self.elsewhere = false;
        let plain = job.kind == Kind::Other;
        let mut signs = Signs::default();
        let mut git = None;
        let mut small: [Option<Node>; KINDS.len()] = [None; KINDS.len()];
        let mut seen = 1;
        let time = |time: i64| time.clamp(0, u32::MAX.into()) as u32;
        let result = reader.read(&job.path, false, |e| {
            seen += 1;
            if seen == 1024 {
                items.fetch_add(seen, Relaxed);
                seen = 0;
            }
            if plain {
                signs.note(e.name.as_bytes(), e.dir);
                if e.name == ".git" && !e.offline {
                    git = Some(e.dir);
                }
            }
            let i = self.nodes.len();
            let mut node = Node {
                bytes: if e.dir { 0 } else { e.allocated },
                amount: if e.dir { 0 } else { e.size },
                inode: e.inode,
                parent: 0,
                name: self.names.len() as u32,
                // Deleting something from a folder changes its date, and so does looking at it.
                changed: match e.name.as_bytes() {
                    _ if e.dir => time(e.created),
                    b".DS_Store" => 0,
                    _ => time(e.modified),
                },
                created: time(e.created),
                copied: 0,
                children: (0, 0),
                kind: job.kind,
                ty: match (e.offline, e.dir) {
                    (true, _) => Type::Offline,
                    (_, true) => Type::Pending,
                    _ => Type::File,
                },
                what: What::NOTHING,
                unread: if e.offline { UNREAD } else { 0 },
            };
            if !e.dir {
                if e.clone != e.inode {
                    node.copied = u32::try_from(e.allocated / BLOCK).unwrap_or(u32::MAX);
                }
                if plain {
                    node.kind = kind::file(e.name);
                }
                let listed = e.offline || job.lists(e.name, e.size, e.allocated, keep);
                if e.links > 1 {
                    let place = if listed {
                        Place::Listed(i)
                    } else {
                        Place::Small(node.kind)
                    };
                    self.links.push((place, e.inode, e.allocated));
                }
                if !listed {
                    let group = small[node.kind as usize].get_or_insert(Node {
                        bytes: 0,
                        amount: 0,
                        inode: 0,
                        changed: 0,
                        created: 0,
                        copied: 0,
                        ty: Type::Small,
                        ..node
                    });
                    group.add(&node);
                    return;
                }
            } else if !e.offline {
                self.folders.push((i, job.path.join(e.name)));
            }
            self.names.extend_from_slice(e.name.as_bytes());
            self.nodes.push(node);
        });
        items.fetch_add(seen, Relaxed);
        self.what = job.what;
        self.kind = job.kind;
        if plain {
            signs.check(&job.path);
            self.what = match git {
                Some(true) if job.path.join(".git/HEAD").exists() => What::REPOSITORY,
                Some(false) if linked_worktree(&job.path) => What::WORKTREE,
                Some(false) => What::REPOSITORY,
                _ => What::holding(signs),
            };
        }
        if let Some(known) = self.what.known()
            && known.by_contents()
        {
            // Everything in here belongs to it.
            self.kind = known.kind;
            for node in &mut self.nodes {
                node.kind = known.kind;
            }
            for (place, ..) in &mut self.links {
                if let Place::Small(kind) = place {
                    *kind = known.kind;
                }
            }
            let mut groups = small.into_iter().flatten();
            let all = groups.next().map(|first| {
                groups.fold(first, |mut all, group| {
                    all.add(&group);
                    all
                })
            });
            small = [None; KINDS.len()];
            small[0] = all.map(|all| Node {
                kind: known.kind,
                ..all
            });
        }
        for mut group in small.into_iter().flatten() {
            group.name = self.names.len() as u32;
            self.nodes.push(group);
        }
        if self.kind == Kind::Other || self.what.each() {
            for (i, path) in &self.folders {
                let what = What::at(path, signs);
                let node = &mut self.nodes[*i];
                node.what = what;
                if let Some(known) = what.known() {
                    node.kind = known.kind;
                }
            }
        }
        result
    }

    /// Leaves out files that `claim` says are counted elsewhere, and any second name for one.
    fn count_once(&mut self, mut claim: impl FnMut(u64) -> bool) {
        let mut seen = HashSet::new();
        for (place, inode, bytes) in self.links.drain(..) {
            let first = seen.insert(inode);
            if first && claim(inode) {
                continue;
            }
            self.elsewhere |= first;
            let node = match place {
                Place::Listed(i) => &mut self.nodes[i],
                Place::Small(kind) => {
                    let group = |n: &&mut Node| n.ty == Type::Small && n.kind == kind;
                    self.nodes.iter_mut().rev().find(group).expect("a group")
                }
            };
            node.bytes -= bytes;
            if node.ty == Type::File {
                node.ty = Type::Linked;
                node.copied = 0;
            }
        }
    }
}

fn linked_worktree(path: &Path) -> bool {
    // A .git file can also belong to a submodule. Read where it points, and never run Git.
    let data = start_of(&path.join(".git"), 4096).unwrap_or_default();
    data.strip_prefix(b"gitdir: ").is_some_and(|to| {
        let to = Path::new(OsStr::from_bytes(to.trim_ascii_end()));
        to.parent().is_some_and(|p| p.ends_with("worktrees"))
    })
}

/// The first bytes of a file, and never of anything that a link leads to.
pub fn start_of(path: &Path, length: usize) -> Option<Vec<u8>> {
    let file = fs::File::options()
        .read(true)
        .custom_flags(mac::NO_LINKS | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let mut data = Vec::new();
    let read = |file: fs::File| file.take(length as u64).read_to_end(&mut data).ok();
    file.metadata()
        .ok()?
        .is_file()
        .then_some(file)
        .and_then(read)?;
    Some(data)
}

impl Index {
    /// Puts what was read from a folder in its place.
    fn add(&mut self, job: &Job, batch: &mut Batch, result: io::Result<u64>) {
        let owner = self[job.id].inode;
        let links = &mut self.links;
        batch.count_once(|inode| *links.entry((job.device, inode)).or_insert(owner) == owner);
        let first = self.nodes.len() as u32;
        let offset = self.names.len() as u32;
        let folder = &mut self.nodes[job.id as usize];
        let root = folder.parent == job.id;
        folder.ty = Type::Folder;
        folder.children = (first, first + batch.nodes.len() as u32);
        folder.what = batch.what;
        folder.kind = batch.kind;
        folder.unread = UNREAD;
        match result {
            Ok(0) => folder.unread = 0,
            Ok(n) => {
                let reason = format!("{n} items here couldn’t be read.");
                self.errors.push((job.path.clone(), reason));
            }
            // It was deleted since its own folder was read.
            Err(e) if e.kind() == ErrorKind::NotFound && !root => folder.unread = 0,
            Err(e) => {
                let reason = match e.raw_os_error() {
                    Some(libc::EPERM) => "Protected by macOS".into(),
                    Some(libc::EACCES) => "Belongs to another user".into(),
                    _ => e.to_string(),
                };
                self.errors.push((job.path.clone(), reason));
            }
        }
        if batch.elsewhere {
            self.nodes[job.id as usize].unread |= ELSEWHERE;
        }
        self.names.extend_from_slice(&batch.names);
        self.nodes.extend(batch.nodes.iter().map(|n| Node {
            parent: job.id,
            name: n.name + offset,
            ..*n
        }));
    }
}

/// What the threads of a scan work on. Every folder is in the index before its contents are.
struct Shared {
    index: Index,
    room: usize,
    full: bool,
    sealed: bool,
    /// Folders that macOS may ask about, for when nothing else is left to read.
    deferred: Vec<Job>,
}

fn walk(
    index: Index,
    mut jobs: Vec<Job>,
    room: usize,
    progress: &Arc<Progress>,
    publish: Option<&dyn Fn(Index)>,
) -> Result<Index, String> {
    let shared = Arc::new(Mutex::new(Shared {
        index,
        room,
        full: false,
        sealed: false,
        deferred: vec![],
    }));
    if !jobs.is_empty() {
        let background = progress.background;
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(THREADS)
            .start_handler(move |_| {
                if background {
                    mac::background();
                }
            })
            .build()
            .map_err(|e| e.to_string())?;
        let (done, finished) = mpsc::channel();
        let (mut waiting, mut items) = (0, 0);
        let mut active = Instant::now();
        let mut next = Instant::now() + Duration::from_millis(300);
        while !progress.stopped() {
            if !jobs.is_empty() {
                let (shared, progress, done) = (shared.clone(), progress.clone(), done.clone());
                let batch = std::mem::take(&mut jobs);
                waiting += 1;
                pool.spawn(move || {
                    rayon::scope(|scope| {
                        for job in batch {
                            let (shared, progress) = (&*shared, &*progress);
                            scope.spawn(move |scope| visit(scope, shared, progress, job));
                        }
                    });
                    done.send(()).ok();
                });
            }
            if waiting == 0 {
                break;
            }
            if finished.recv_timeout(Duration::from_millis(100)).is_ok() {
                waiting -= 1;
            }
            let seen = progress.items.load(Relaxed);
            if seen != items {
                items = seen;
                active = Instant::now();
                if let Some(publish) = publish
                    && waiting > 0
                    && active >= next
                {
                    let so_far = shared.lock().unwrap().index.clone();
                    publish(so_far.finish());
                    // Adding everything up takes longer as the index grows.
                    next = Instant::now() + (active.elapsed() * 10).max(Duration::from_millis(700));
                }
            }
            // One thread that macOS has stopped to ask someone shouldn't hold up the rest.
            if waiting == 0 || active.elapsed() >= Duration::from_millis(400) {
                jobs = std::mem::take(&mut shared.lock().unwrap().deferred);
            }
            if active.elapsed() >= Duration::from_secs(4) {
                break;
            }
        }
    }
    let mut state = shared.lock().unwrap();
    state.sealed = true;
    if state.full {
        return Err("There are too many files here. Scan a smaller folder.".into());
    }
    if progress.cancel.load(Relaxed) {
        return Err("Scan stopped".into());
    }
    let mut index = std::mem::take(&mut state.index);
    drop(state);
    index.stopped |= progress.finish.load(Relaxed);
    let reason = if index.stopped {
        "The scan ended before reading this folder."
    } else {
        "macOS didn’t answer. Check for a permission prompt."
    };
    for id in 0..index.nodes.len() as u32 {
        if index[id].ty == Type::Pending && index[id].unread == 0 {
            index.nodes[id as usize].unread = UNREAD;
            index.errors.push((index.path(id), reason.into()));
        }
    }
    index.errors.sort_unstable();
    Ok(index.finish())
}

fn visit<'a>(
    scope: &rayon::Scope<'a>,
    shared: &'a Mutex<Shared>,
    progress: &'a Progress,
    job: Job,
) {
    thread_local! {
        static BUFFERS: RefCell<(Reader, Batch)> = RefCell::default();
    }
    if progress.stopped() {
        return;
    }
    BUFFERS.with_borrow_mut(|(reader, batch)| {
        let keep = shared.lock().unwrap().index.keep;
        let result = batch.read(reader, &job, keep, &progress.items);
        let mut state = shared.lock().unwrap();
        if state.sealed || state.full {
            drop(state);
            if result.is_ok()
                && !progress.stopped()
                && let Some(tell) = &progress.late
            {
                tell(job.path);
            }
            return;
        }
        let first = state.index.nodes.len();
        if first + batch.nodes.len() >= GONE as usize
            || state.index.names.len() + batch.names.len() >= u32::MAX as usize
        {
            state.full = true;
            return;
        }
        state.index.add(&job, batch, result);
        if state.index.nodes.len() > state.room {
            state.index.keep = state.index.keep.max(LISTED);
        }
        for (i, path) in batch.folders.drain(..) {
            let next = Job {
                path,
                id: (first + i) as u32,
                device: job.device,
                what: batch.nodes[i].what,
                kind: batch.nodes[i].kind,
            };
            if matches!(job.kind, Kind::Other | Kind::Caches) && may_prompt(&next.path) {
                state.deferred.push(next);
            } else {
                scope.spawn(move |scope| visit(scope, shared, progress, next));
            }
        }
    })
}

/// Copies an index, and reads the folders that changed on the way.
struct Update<'a> {
    old: &'a Index,
    /// Folders to read again, and whether that goes for everything inside them.
    changed: HashMap<u32, bool>,
    /// Changed folders that the old index doesn't have.
    unknown: Vec<PathBuf>,
    /// Others like that are already somewhere else, or deleted.
    lost: bool,
    /// Folders in the ones that changed, by device and inode. Those that only moved are taken out.
    known: HashMap<(u32, u64), u32>,
    new: Index,
    /// Where everything in the new index was before, or `GONE`.
    origin: Vec<u32>,
    jobs: Vec<Job>,
}

impl<'a> Update<'a> {
    fn new(old: &'a Index) -> Self {
        let mut new = Index {
            nodes: Vec::with_capacity(old.nodes.len() + old.nodes.len() / 16),
            names: Vec::with_capacity(old.names.len() + old.names.len() / 16),
            roots: old.roots.clone(),
            devices: old.devices.clone(),
            keep: old.keep,
            scanned: old.scanned,
            elapsed: old.elapsed,
            event: old.event,
            stopped: old.stopped,
            ..Default::default()
        };
        for &root in &old.roots {
            let name = new.names.len() as u32;
            new.nodes.push(Node { name, ..old[root] });
            new.names.extend_from_slice(old.name(root).as_bytes());
        }
        Self {
            old,
            changed: HashMap::new(),
            unknown: vec![],
            lost: false,
            known: HashMap::new(),
            new,
            origin: old.roots.clone(),
            jobs: vec![],
        }
    }

    fn run(mut self, items: &AtomicU64) -> (Index, Vec<Job>) {
        self.prepare();
        let mut reader = Reader::default();
        let mut batch = Batch::default();
        let mut id = 0;
        while let Some(&node) = self.new.nodes.get(id as usize) {
            let from = self.origin[id as usize];
            match (node.ty, self.changed.get(&from)) {
                (Type::Folder, None) if from != GONE => self.copy(id, from),
                (Type::Folder, Some(false)) => {
                    self.read(id, from, &mut reader, &mut batch, items);
                }
                (Type::Folder | Type::Pending, Some(_)) => self.queue(id),
                _ => {}
            }
            id += 1;
        }
        // Files that were counted in a folder that is gone may have another name elsewhere.
        let mut gone: Vec<_> = self.known.drain().map(|((on, _), id)| (on, id)).collect();
        let mut owners = HashSet::new();
        while let Some((device, id)) = gone.pop() {
            owners.insert((device, self.old[id].inode));
            let children = self.old[id].children();
            gone.extend(
                children
                    .filter(|&id| self.old[id].dir())
                    .map(|id| (device, id)),
            );
        }
        let links = &mut self.new.links;
        links.retain(|&(device, _), owner| !owners.contains(&(device, *owner)));
        for (path, reason) in &self.old.errors {
            let gone = self.old.locate(path).is_some_and(|(id, exact)| {
                let kept = || self.new.locate(path).is_some_and(|(_, exact)| exact);
                exact && (self.changed.contains_key(&id) || !kept())
            });
            if !gone {
                self.new.errors.push((path.clone(), reason.clone()));
            }
        }
        (self.new, self.jobs)
    }

    /// Notes what was in the folders that will be read again.
    fn prepare(&mut self) {
        let old = self.old;
        let mut again = HashSet::new();
        for (&id, &deep) in &self.changed {
            let device = old.device(id);
            let mut folders = vec![id];
            while let Some(id) = folders.pop() {
                again.insert((device, old[id].inode));
                if deep {
                    folders.extend(old[id].children().filter(|&child| old[child].dir()));
                }
            }
            for child in old[id].children().filter(|&child| old[child].dir()) {
                self.known.insert((device, old[child].inode), child);
            }
        }
        let links = old.links.iter();
        self.new.links = links
            .filter(|&(&(device, _), &owner)| !again.contains(&(device, owner)))
            .map(|(&link, &owner)| (link, owner))
            .collect();
    }

    fn copy(&mut self, id: u32, from: u32) {
        let old = self.old;
        let range = old[from].children();
        let first = self.new.nodes.len() as u32;
        self.new.nodes[id as usize].children = (first, first + range.len() as u32);
        if range.is_empty() {
            return;
        }
        let start = old[range.start].name;
        let after = old.nodes.get(range.end as usize);
        let end = after.map_or(old.names.len(), |n| n.name as usize);
        let offset = self.new.names.len() as u32;
        self.new
            .names
            .extend_from_slice(&old.names[start as usize..end]);
        for child in range {
            let node = old[child];
            self.new.nodes.push(Node {
                parent: id,
                name: node.name - start + offset,
                ..node
            });
            self.origin.push(child);
        }
    }

    fn read(
        &mut self,
        id: u32,
        from: u32,
        reader: &mut Reader,
        batch: &mut Batch,
        items: &AtomicU64,
    ) {
        let job = self.new.job(id, self.new.path(id));
        let result = batch.read(reader, &job, self.new.keep, items);
        // Until something is found inside.
        let node = &mut self.new.nodes[id as usize];
        node.changed = node.created;
        let first = self.new.nodes.len();
        self.new.add(&job, batch, result);
        self.origin.resize(self.new.nodes.len(), GONE);
        for (i, path) in batch.folders.drain(..) {
            let i = first + i;
            let node = self.new.nodes[i];
            let before = self.known.get(&(job.device, node.inode)).copied();
            match before.filter(|&before| self.kept(before, from, &node, &path)) {
                Some(before) => {
                    self.known.remove(&(job.device, node.inode));
                    self.origin[i] = before;
                    self.new.nodes[i] = Node {
                        parent: node.parent,
                        name: node.name,
                        ..self.old[before]
                    };
                }
                None => self.queue(i as u32),
            }
        }
    }

    /// Whether what is known about a folder from before still goes for this one in `from`.
    fn kept(&self, before: u32, from: u32, node: &Node, path: &Path) -> bool {
        let was = &self.old[before];
        let named = self.old.job(before, PathBuf::new());
        let renamed = !path.ends_with(self.old.name(before));
        // Some drives use a number again, but not for a folder made at the same time.
        node.created == was.created
            && node.kind == named.kind
            && (node.what == named.what || named.what.checkout())
            // The names of the folders around something can decide what it is.
            && (was.parent == from && !renamed || !node.plain() && !self.lost)
            && !self.unknown.iter().any(|changed| short(changed).starts_with(short(path)))
    }

    /// Has a folder read again with everything in it.
    fn queue(&mut self, id: u32) {
        let job = self.new.job(id, self.new.path(id));
        let node = &mut self.new.nodes[id as usize];
        node.ty = Type::Pending;
        node.children = (0, 0);
        node.what = job.what;
        node.kind = job.kind;
        node.unread = 0;
        self.jobs.push(job);
    }
}

/// Folders that macOS may stop to ask about. Every one is still read, only later.
fn may_prompt(path: &Path) -> bool {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(OsStr::to_str))
    else {
        return false;
    };
    let home = |path: &Path| path.parent().is_some_and(|p| p.ends_with("Users"));
    if parent == Path::new(DATA) || parent == Path::new("/") {
        return name.starts_with('.') || matches!(name, "Library" | "private");
    }
    if home(parent) {
        return matches!(
            name,
            "Desktop" | "Documents" | "Downloads" | "Movies" | "Music" | "Pictures" | ".Trash"
        );
    }
    if parent.ends_with("Library") && parent.parent().is_some_and(home) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{duplicates::Search, testing};
    use std::os::unix::fs::symlink;

    fn read(paths: &[PathBuf], keep: u64) -> Index {
        scan(paths, Some(keep), &Arc::default(), None).unwrap()
    }

    /// Everything the window can show about each path.
    fn everything(index: &Index) -> Vec<String> {
        let line = |id: u32| {
            let n = &index[id];
            let shown = (n.bytes, n.amount, n.kind, n.ty, n.what, n.incomplete());
            let dates = (n.changed, n.created, n.copied);
            format!("{} {shown:?} {dates:?}", index.path(id).display())
        };
        let mut all: Vec<_> = (0..index.nodes.len() as u32).map(line).collect();
        all.push(format!(
            "{:?} {:?} {:?}",
            index.totals, index.small, index.errors
        ));
        let hidden = index.hidden.iter();
        all.extend(hidden.map(|&id| format!("{} is hidden", index.path(id).display())));
        let ranked = [&index.highlights, &index.large]
            .into_iter()
            .chain(&index.by_kind);
        all.extend(ranked.map(|ids| {
            format!(
                "{:?}",
                ids.iter().map(|&i| index[i].bytes).collect::<Vec<_>>()
            )
        }));
        all.sort_unstable();
        all
    }

    #[test]
    fn finishing_early_keeps_what_was_read() {
        let root = std::env::current_dir().unwrap();
        let progress = Arc::<Progress>::default();
        progress.finish.store(true, Relaxed);
        let index = scan(std::slice::from_ref(&root), None, &progress, None).unwrap();
        assert!(index.stopped && index[index.roots[0]].incomplete());
        assert_eq!(index.stalled, 1);
        assert_eq!(index.errors[0].0, root.canonicalize().unwrap());
    }

    #[test]
    fn folders_that_may_prompt_are_still_read() {
        let root = testing::folder("delayed");
        let documents = root.join("Users/tester/Documents");
        let cache = root.join("Users/tester/Library/Caches/com.apple.example");
        fs::create_dir_all(&documents).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::write(documents.join("note"), b"notes").unwrap();
        fs::write(cache.join("part"), vec![1; 16384]).unwrap();
        let index = read(std::slice::from_ref(&root), 0);
        assert_eq!(index.files, 2);
        assert!(index.errors.is_empty());
        assert_eq!(index.total(), index[index.roots[0]].bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn overlapping_roots_hard_links_projects_and_recovery() {
        let root = testing::folder("scan");
        let repository = root.join("first/repo");
        let checkout = root.join("second/branch");
        let build = repository.join("target/debug");
        let package = checkout.join("node_modules/dep");
        for path in [
            &repository.join(".git"),
            &build,
            &package,
            &checkout.join("submodule"),
            &root.join("second/not-git/.git"),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(repository.join("Cargo.toml"), b"[package]").unwrap();
        fs::write(repository.join(".git/HEAD"), b"ref: refs/heads/main").unwrap();
        let pointer = b"gitdir: ../../repo/.git/worktrees/branch\n";
        fs::write(checkout.join(".git"), pointer).unwrap();
        let pointer = b"gitdir: ../.git/modules/lib\n";
        fs::write(checkout.join("submodule/.git"), pointer).unwrap();
        let contents = vec![4; 1_200_000];
        fs::write(build.join("tool"), &contents).unwrap();
        fs::write(package.join("copy"), &contents).unwrap();
        fs::hard_link(package.join("copy"), package.join("copy-link")).unwrap();
        fs::write(repository.join("shared"), &contents[..9000]).unwrap();
        fs::hard_link(repository.join("shared"), checkout.join("shared")).unwrap();
        symlink(&root, repository.join("loop")).unwrap();
        let missing = root.join("missing");
        let paths = [
            root.join("second"),
            repository.clone(),
            build,
            checkout.clone(),
            missing.clone(),
        ];
        let index = read(&paths, 0);
        let alias = Path::new(DATA).join(root.strip_prefix("/").unwrap());
        if alias.is_dir() {
            let combined = read(&[repository.clone(), alias], 0);
            assert_eq!(combined.roots.len(), 1);
            assert_eq!(combined.total(), index.total());
        }
        assert_eq!(index.roots.len(), 2);
        assert_eq!(index.errors[0].0, missing);
        assert_eq!(index.files, 9);
        let mut projects: Vec<_> = index.projects.iter().collect();
        projects.sort_unstable_by_key(|(id, _)| index.path(**id));
        let paths: Vec<_> = projects.iter().map(|(id, _)| index.path(**id)).collect();
        assert_eq!(
            paths,
            [repository, checkout.clone(), checkout.join("submodule")]
        );
        let worktree = projects[1].1;
        assert!(worktree.worktree && !projects[0].1.worktree && !projects[2].1.worktree);
        assert_eq!(worktree.usage[0].0, Kind::Packages);
        assert_eq!(worktree.generated.len(), 1);
        assert_eq!(
            index.path(worktree.generated[0]),
            checkout.join("node_modules")
        );
        assert_eq!(index.suggestions.len(), 2);
        let roots = index.roots.iter().map(|&id| index[id].bytes);
        assert_eq!(index.total(), roots.sum::<u64>());
        let highlights = index.highlights.iter().map(|&id| index[id].bytes);
        assert_eq!(index.total(), highlights.sum::<u64>());

        // Every name for the same file counts once, wherever it was read first.
        let files = index.candidates(1_000_000..u64::MAX);
        assert_eq!(files.len(), 2);
        let groups = Mutex::new(0);
        let failed =
            Search::default().run(files, |id| index.path(id), |_| *groups.lock().unwrap() += 1);
        assert_eq!((failed, groups.into_inner().unwrap()), (0, 1));

        fs::create_dir(&missing).unwrap();
        let cancelled = Arc::<Progress>::default();
        cancelled.cancel.store(true, Relaxed);
        assert!(scan(std::slice::from_ref(&missing), None, &cancelled, None).is_err());
        assert!(read(&[missing], 0).errors.is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn suggests_folders_of_projects_and_not_of_tools() {
        let root = testing::folder("suggest");
        let hidden = root.join(".agent/worktrees/fix/node_modules");
        let library = root.join("website/packages/lib/node_modules");
        let python = root.join("website/server/__pycache__");
        let project = root.join("website/node_modules");
        for (folder, size) in [
            (&hidden, 1_200_000),
            (&library, 1_200_000),
            (&python, 1_200_000),
            (&project, 1_200_000),
            (&root.join("tools/bin"), 1200),
            (&root.join("tools/lib/node_modules"), 1_200_000),
            (&root.join("tools/lib/python/json/__pycache__"), 1_200_000),
            (&root.join(".tool/global/node_modules"), 1_200_000),
            (&root.join("Library/editor/node_modules"), 1_200_000),
            (&root.join("tiny/node_modules"), 1200),
        ] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("package"), vec![1; size]).unwrap();
        }
        // Homebrew keeps the tools it installs in its own repository.
        fs::create_dir(root.join("tools/.git")).unwrap();
        fs::write(root.join("tools/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let pointer = b"gitdir: /repository/.git/worktrees/fix\n";
        fs::write(hidden.with_file_name(".git"), pointer).unwrap();
        let index = read(std::slice::from_ref(&root), 0);
        let mut found: Vec<_> = index.suggestions.iter().map(|&id| index.path(id)).collect();
        found.sort_unstable();
        assert_eq!(found, [hidden, project, library, python]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn small_files_are_counted_together_and_listed_on_demand() {
        let root = testing::folder("small");
        fs::write(root.join("a.png"), vec![1; 5000]).unwrap();
        fs::write(root.join("b.png"), vec![1; 9000]).unwrap();
        fs::write(root.join("c.txt"), vec![1; 5000]).unwrap();
        fs::write(root.join("film.mov"), vec![1; 1_200_000]).unwrap();
        fs::hard_link(root.join("a.png"), root.join("same.png")).unwrap();
        fs::create_dir(root.join("notes")).unwrap();
        fs::write(root.join("notes/d.txt"), vec![1; 5000]).unwrap();
        let all = read(std::slice::from_ref(&root), 0);
        let index = read(std::slice::from_ref(&root), LISTED);
        let folder = index.roots[0];
        assert_eq!(index[folder].children().len(), 4);
        assert_eq!((index.files, index.totals), (all.files, all.totals));
        assert_eq!(index.small[Kind::Media as usize].0, 3);
        let highlights: Vec<_> = index.highlights.iter().map(|&id| index.name(id)).collect();
        assert_eq!(highlights, ["film.mov", "notes"]);

        let mut listing = crate::index::Listing::new(Arc::new(index));
        assert!(listing.outdated(folder));
        let _ = listing.show(small_files(&listing, folder).unwrap());
        assert!(!listing.outdated(folder));
        let mut names: Vec<_> = listing
            .contents(folder)
            .into_iter()
            .map(|id| listing.name(id))
            .collect();
        names.sort_unstable();
        let expected = ["a.png", "b.png", "c.txt", "film.mov", "notes", "same.png"];
        assert_eq!(names, expected);
        // One file says that there is a checkout in what a tool made.
        let package = root.join("node_modules/package");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join(".git"), "gitdir: ../../.git/modules/package\n").unwrap();
        fs::write(package.join("index.js"), "1").unwrap();
        let newer = refresh(&listing, [change(&root, false)], &Arc::default());
        let newer = crate::index::Listing::new(Arc::new(newer.unwrap().unwrap()));
        let hidden = testing::find(&newer, &package);
        assert_eq!(newer.hidden, [hidden]);
        let small = small_files(&newer, hidden).unwrap();
        assert_eq!((newer[hidden].children().len(), small.nodes.len()), (2, 1));
        fs::remove_dir_all(root.join("node_modules")).unwrap();

        // What was chosen stays chosen when the folder changes.
        let named = |listing: &crate::index::Listing, name: &str| {
            let ids = listing.contents(folder).into_iter();
            ids.into_iter().find(|&id| listing.name(id) == name)
        };
        let chosen = named(&listing, "c.txt").unwrap();
        let gone = named(&listing, "b.png").unwrap();
        let replaced = [named(&listing, "a.png"), named(&listing, "film.mov")];
        fs::remove_file(root.join("b.png")).unwrap();
        fs::create_dir(root.join("new")).unwrap();
        // Another file with the same name and size isn't what was chosen.
        for (name, size) in [("a.png", 5000), ("film.mov", 1_200_000)] {
            fs::write(root.join("other"), vec![2; size]).unwrap();
            fs::rename(root.join("other"), root.join(name)).unwrap();
        }
        let newer = refresh(&listing, [change(&root, false)], &Arc::default());
        let newer = newer.unwrap().unwrap();
        let moved = newer.follow(&listing);
        let now = listing.update(Arc::new(newer), moved);
        assert!(listing.outdated(folder));
        let then = listing.show(small_files(&listing, folder).unwrap());
        assert_eq!(now(chosen).and_then(&then), named(&listing, "c.txt"));
        assert_eq!(now(gone).and_then(&then), None);
        for before in replaced {
            assert_eq!(now(before.unwrap()).and_then(&then), None);
        }

        // Nothing adds up differently when a file is only renamed.
        fs::rename(root.join("c.txt"), root.join("z.txt")).unwrap();
        let newer = refresh(&listing, [change(&root, false)], &Arc::default());
        let newer = newer.unwrap().unwrap();
        let moved = newer.follow(&listing);
        let _ = listing.update(Arc::new(newer), moved);
        assert!(listing.outdated(folder));
        let _ = listing.show(small_files(&listing, folder).unwrap());
        assert!(named(&listing, "c.txt").is_none() && !listing.outdated(folder));
        assert_eq!(
            listing.path(named(&listing, "z.txt").unwrap()),
            root.join("z.txt")
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn change(path: &Path, deep: bool) -> Change {
        Change {
            path: path.to_owned(),
            deep,
        }
    }

    #[test]
    fn a_file_with_several_names_counts_once_after_any_of_them_changes() {
        for keep in [0, LISTED] {
            let root = testing::folder("links");
            let (a, b, c) = (root.join("a"), root.join("b"), root.join("c"));
            for folder in [&a, &b, &c] {
                fs::create_dir(folder).unwrap();
            }
            fs::write(a.join("file"), vec![1; 9000]).unwrap();
            let first = read(std::slice::from_ref(&root), keep);
            let mut index = first.clone();
            let mut check = |folders: &[&PathBuf], files| {
                let changes = folders.iter().map(|path| change(path, false));
                index = refresh(&index, changes, &Arc::default()).unwrap().unwrap();
                assert_eq!((index.files, index.total()), (files, first.total()));
            };
            // The folder with the first name isn't reported when it gets another one.
            fs::hard_link(a.join("file"), b.join("file")).unwrap();
            check(&[&b], 2);
            fs::hard_link(b.join("file"), c.join("file")).unwrap();
            check(&[&c], 3);
            // The one that counted the file goes, by itself and then with its folder.
            fs::remove_file(b.join("file")).unwrap();
            check(&[&b], 2);
            fs::remove_dir_all(&a).unwrap();
            check(&[&root], 1);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn folders_can_become_readable_and_places_can_change_as_a_whole() {
        use fs::Permissions;
        use std::os::unix::fs::PermissionsExt;
        let root = testing::folder("locked");
        let folder = root.join("folder");
        let locked = folder.join("locked");
        fs::create_dir_all(locked.join("inner")).unwrap();
        fs::write(locked.join("inner/file"), vec![1; 9000]).unwrap();
        let all = read(std::slice::from_ref(&root), 0);
        fs::set_permissions(&locked, Permissions::from_mode(0o000)).unwrap();

        // Everything inside is read again, and one folder can't be any more.
        let index = refresh(&all, [change(&folder, true)], &Arc::default());
        let index = index.unwrap().unwrap();
        assert_eq!((index.files, index.errors.len()), (0, 1));
        assert!(index[testing::find(&index, &folder)].incomplete());
        let unread: Vec<_> = index.unread().collect();
        assert_eq!(unread, [change(&locked, true)]);
        fs::set_permissions(&locked, Permissions::from_mode(0o700)).unwrap();
        let index = refresh(&index, unread, &Arc::default()).unwrap().unwrap();
        assert_eq!(everything(&index), everything(&all));

        // macOS can only say that something changed around all of it.
        fs::write(locked.join("new"), vec![1; 9000]).unwrap();
        let around = [change(Path::new("/"), true)];
        let index = refresh(&index, around, &Arc::default()).unwrap().unwrap();
        assert_eq!(index.files, 2);
        let elsewhere = [change(&root.with_extension("other"), true)];
        assert!(
            refresh(&index, elsewhere, &Arc::default())
                .unwrap()
                .is_none()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refreshing_matches_a_new_scan() {
        refresh_at_random("refresh", 0, false);
    }

    #[test]
    fn refreshing_matches_a_new_scan_that_counts_small_files_together() {
        refresh_at_random("refresh-small", 6000, false);
    }

    #[test]
    fn refreshing_matches_a_new_scan_of_files_with_several_names() {
        refresh_at_random("refresh-links", 0, true);
    }

    /// Changes files at random and checks that reading only what changed gives the same results as
    /// reading everything.
    fn refresh_at_random(name: &str, keep: u64, links: bool) {
        // As in the app, reading a file doesn't count as using it.
        mac::prepare().unwrap();
        let root = testing::folder(name);
        let mut seed = 7 + keep + u64::from(links);
        let mut random = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let names = [
            "a",
            "b",
            "node_modules",
            "target",
            "Cargo.toml",
            ".git",
            "HEAD",
            "Library",
            "Assets",
            "ProjectSettings",
            "film.mov",
            "notes.txt",
            "Caches",
        ];
        // Linux gives a new folder the number of a deleted one unless it is still open. APFS never
        // uses a number twice.
        let mut held = vec![];
        let mut folders = vec![root.clone()];
        let mut index = read(std::slice::from_ref(&root), keep);
        for round in 0..150 {
            let mut changed = HashSet::new();
            for _ in 0..1 + random(6) {
                let folder = folders[random(folders.len())].clone();
                let path = folder.join(names[random(names.len())]);
                let exists = path.symlink_metadata().is_ok();
                match random(if links { 12 } else { 10 }) {
                    0..4 if !exists => {
                        fs::create_dir(&path).unwrap();
                        held.push(fs::File::open(&path).unwrap());
                        folders.push(path.clone());
                    }
                    0..6 if !path.is_dir() => {
                        // Most programs replace a file instead of changing what is in it.
                        if links && exists {
                            fs::remove_file(&path).unwrap();
                        }
                        fs::write(&path, vec![1; random(4) * 5000]).unwrap();
                    }
                    6 if path.is_dir() => fs::remove_dir_all(&path).unwrap(),
                    7 | 8 if exists => {
                        let to = folders[random(folders.len())].join(names[random(names.len())]);
                        if to.symlink_metadata().is_ok() || to.starts_with(&path) {
                            continue;
                        }
                        fs::rename(&path, &to).unwrap();
                        changed.insert(to.parent().unwrap().to_owned());
                    }
                    9 if exists && !path.is_dir() => fs::remove_file(&path).unwrap(),
                    10.. if exists && !path.is_dir() => {
                        let to = folders[random(folders.len())].clone();
                        // Nothing says that the folder with the other name changed.
                        if fs::hard_link(&path, to.join(names[random(names.len())])).is_ok() {
                            changed.insert(to);
                        }
                        continue;
                    }
                    _ => continue,
                }
                changed.insert(folder);
                folders.retain(|folder| folder.is_dir());
                let mut inside = vec![root.clone()];
                while let Some(folder) = inside.pop() {
                    if !folders.contains(&folder) {
                        folders.push(folder.clone());
                    }
                    let items = fs::read_dir(folder)
                        .unwrap()
                        .map(|item| item.unwrap().path());
                    inside.extend(items.filter(|path| path.is_dir()));
                }
            }
            let deep = random(5) == 0;
            let changes = changed.into_iter().map(|path| Change { path, deep });
            if let Some(newer) = refresh(&index, changes, &Arc::default()).unwrap() {
                let moved = newer.follow(&index);
                for (before, &after) in moved.iter().enumerate().filter(|(_, id)| **id != GONE) {
                    assert_eq!(index.path(before as u32), newer.path(after));
                }
                index = newer;
            }
            let sums = |index: &Index| (index.files, index.total());
            // What is known about one folder is also what a scan of only that one finds.
            let part = &folders[random(folders.len())];
            if let Some((id, true)) = index.locate(part) {
                let (only, again) = index.only(id, part);
                let again = refresh(&only, again, &Arc::default()).unwrap();
                let only = again.unwrap_or_else(|| only.finish());
                let fresh = read(std::slice::from_ref(part), keep);
                assert_eq!(sums(&only), sums(&fresh), "round {round}, only {part:?}");
            }
            let fresh = read(std::slice::from_ref(&root), keep);
            if links {
                // Which of its names a file counts for depends on what is read first.
                assert_eq!(sums(&index), sums(&fresh), "round {round}, with links");
                continue;
            }
            let (now, expected) = (everything(&index), everything(&fresh));
            let difference = now.iter().zip(&expected).find(|(a, b)| a != b);
            assert_eq!(difference, None, "round {round}, listing from {keep} bytes");
            assert_eq!(now.len(), expected.len());
        }
        fs::remove_dir_all(root).unwrap();
    }
}

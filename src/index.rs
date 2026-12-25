//! What a scan found: a tree of folders with the files worth listing.
use crate::{
    kind::{KINDS, Kind},
    known::{Back, What},
    mac,
    scan::Change,
};
use rayon::prelude::*;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    ffi::OsStr,
    ops::Range,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// The volume with everything the user can change. macOS shows its folders under `/` too.
pub const DATA: &str = "/System/Volumes/Data";
/// When there are too many files to list, those under this size are counted together. A whole
/// drive then fits in memory and in one small file.
pub const LISTED: u64 = 1_000_000;
/// Files from this size are in `large`.
pub const LARGE: u64 = 10_000_000;
/// The id of something that no longer exists.
pub const GONE: u32 = u32::MAX;
/// What drives give files space in.
pub(crate) const BLOCK: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    /// A folder that hasn't been read.
    Pending,
    Folder,
    File,
    /// All the files of one kind in a folder that are too small to list.
    Small,
    /// Another name for a file that is counted where it was first seen.
    Linked,
    /// Kept in the cloud, so it takes no space here.
    Offline,
}

#[derive(Clone, Copy, Debug)]
pub struct Node {
    /// Space used on disk. A folder's includes everything inside it.
    pub bytes: u64,
    /// A file's length, or how many files a folder or a group of small files holds.
    pub amount: u64,
    pub inode: u64,
    /// The folder this is in. A root is its own parent.
    pub parent: u32,
    pub(crate) name: u32,
    /// When this was last changed, in Unix seconds. For a folder, that is when any file inside
    /// was. Zero when unknown.
    pub changed: u32,
    /// When this was made.
    pub created: u32,
    /// The part of `bytes` in files that started as copies of others, in blocks. They share
    /// their space until one of them is changed.
    pub(crate) copied: u32,
    pub(crate) children: (u32, u32),
    pub kind: Kind,
    pub ty: Type,
    /// What a folder is.
    pub what: What,
    /// What is missing from this, if anything.
    pub(crate) unread: u8,
}

/// Something in this folder couldn't be read.
pub(crate) const UNREAD: u8 = 1;
/// The same for a folder further inside.
const INSIDE: u8 = 2;
/// Some files in this folder have another name in a different one, and count there.
pub(crate) const ELSEWHERE: u8 = 4;

impl Node {
    pub fn dir(&self) -> bool {
        matches!(self.ty, Type::Folder | Type::Pending)
    }

    /// Whether this or anything inside it couldn't be read, so its size is too small.
    pub fn incomplete(&self) -> bool {
        self.unread & (UNREAD | INSIDE) != 0
    }

    pub fn children(&self) -> Range<u32> {
        self.children.0..self.children.1
    }

    pub fn files(&self) -> u64 {
        match self.ty {
            Type::Folder | Type::Pending | Type::Small => self.amount,
            _ => 1,
        }
    }

    pub fn length(&self) -> u64 {
        match self.ty {
            Type::Folder | Type::Pending | Type::Small => 0,
            _ => self.amount,
        }
    }

    /// Counts a file, or another group of them, with this group.
    pub(crate) fn add(&mut self, other: &Node) {
        self.bytes += other.bytes;
        self.amount += other.files();
        self.changed = self.changed.max(other.changed);
        // The first, so that everything in the group is at least this new.
        self.created = match (self.created, other.created) {
            (0, time) | (time, 0) => time,
            (a, b) => a.min(b),
        };
        self.copied = self.copied.saturating_add(other.copied);
    }

    /// Whether this hasn't changed since then. Without a time, anything will do.
    pub fn idle_since(&self, time: Option<u32>) -> bool {
        time.is_none_or(|time| self.changed != 0 && self.changed < time)
    }

    /// Space in files that started as copies of others.
    pub fn copied(&self) -> u64 {
        u64::from(self.copied) * BLOCK
    }

    /// Whether only the things inside this say what it is.
    pub fn plain(&self) -> bool {
        self.dir() && (self.kind == Kind::Other || self.what.each())
    }

    /// Sorts the largest first, and equal ones in the same order after every scan.
    pub fn rank(&self) -> (Reverse<u64>, u64) {
        (Reverse(self.bytes), self.inode)
    }
}

/// A repository or worktree, and what can be made again inside it.
#[derive(Clone, Default, Debug)]
pub struct Project {
    /// The two kinds that take the most space.
    pub usage: Vec<(Kind, u64)>,
    pub generated: Vec<u32>,
    pub generated_bytes: u64,
    pub worktree: bool,
    /// When anything else was last changed, except by Git.
    pub changed: u32,
    /// Repositories and worktrees right inside this one. Each stands by itself.
    pub nested: Vec<u32>,
}

#[derive(Clone, Default)]
pub struct Index {
    pub(crate) nodes: Vec<Node>,
    pub(crate) names: Vec<u8>,
    pub roots: Vec<u32>,
    /// The device each root is on.
    pub(crate) devices: Vec<u32>,
    /// The folder that counts each file with several names. Both are inodes on that device.
    pub(crate) links: HashMap<(u32, u64), u64>,
    pub errors: Vec<(PathBuf, String)>,
    /// Files under this size may be counted together. Every larger one is listed.
    pub keep: u64,
    /// When everything was last read from end to end, in Unix seconds, and how long that took.
    pub scanned: u64,
    pub elapsed: Duration,
    /// The last change in macOS's log that this includes. Zero without a log to go by.
    pub(crate) event: u64,
    /// The scan ended before reading every folder.
    pub stopped: bool,

    // Everything below follows from the tree. `finish` works it out.
    pub totals: [u64; KINDS.len()],
    pub by_kind: [Vec<u32>; KINDS.len()],
    /// Files and bytes that `by_kind` leaves out because each file is small.
    pub small: [(u64, u64); KINDS.len()],
    pub files: u64,
    /// The projects, apps, folders and files that add up to most of the space.
    pub highlights: Vec<u32>,
    pub large: Vec<u32>,
    pub projects: HashMap<u32, Project>,
    /// Checkouts in what tools made, such as the sources of a package. They aren't projects.
    pub hidden: Vec<u32>,
    /// Folders that tools made and that nobody wrote anything in, the largest first.
    pub suggestions: Vec<u32>,
    /// Folders that never answered, usually because macOS is asking for permission.
    pub stalled: usize,
    /// Total and free space, when every root is on one drive.
    pub capacity: Option<(u64, u64)>,
    /// What macOS says the startup disk's two volumes use.
    pub system_and_data: Option<u64>,
}

impl std::ops::Index<u32> for Index {
    type Output = Node;
    fn index(&self, id: u32) -> &Node {
        &self.nodes[id as usize]
    }
}

impl Index {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn name(&self, id: u32) -> &OsStr {
        name(&self.nodes, &self.names, id as usize)
    }

    pub fn path(&self, id: u32) -> PathBuf {
        let mut parts = vec![self.name(id)];
        let mut id = id;
        while self[id].parent != id {
            id = self[id].parent;
            parts.push(self.name(id));
        }
        parts.into_iter().rev().collect()
    }

    pub fn root(&self, mut id: u32) -> u32 {
        while self[id].parent != id {
            id = self[id].parent;
        }
        id
    }

    pub fn device(&self, id: u32) -> u32 {
        // Roots are the first nodes, in order.
        self.devices[self.root(id) as usize]
    }

    pub fn total(&self) -> u64 {
        self.totals.iter().sum()
    }

    /// Files to compare, with their lengths. One in the Trash is no reason to delete the other.
    pub fn candidates(&self, lengths: Range<u64>) -> Vec<(u64, u32)> {
        let wanted = |n: &Node| {
            n.ty == Type::File
                && n.kind != Kind::Trash
                && n.amount > 0
                && lengths.contains(&n.amount)
        };
        let nodes = self.nodes.iter().zip(0..);
        nodes
            .filter(|(n, _)| wanted(n))
            .map(|(n, id)| (n.amount, id))
            .collect()
    }

    /// What all but one of these files with the same contents take. Copies that Finder and some
    /// tools make share their space until one of them changes, so losing one gives nothing back.
    pub fn extra(&self, files: &[u32]) -> u64 {
        let own = files.iter().filter(|&&id| self[id].copied == 0).count() as u64;
        self[files[0]].length() * own.saturating_sub(1)
    }

    /// Folders that couldn't be read, or not completely.
    pub fn unread(&self) -> impl Iterator<Item = Change> {
        let ids = 0..self.nodes.len() as u32;
        ids.filter(|&id| self[id].dir() && self[id].unread & UNREAD != 0)
            .map(|id| Change {
                path: self.path(id),
                deep: true,
            })
    }

    /// Both volumes of the startup disk, when this is about all of it.
    fn startup(&self) -> Option<[u32; 2]> {
        match self.roots[..] {
            [system, data] if self.name(system) == "/" && self.name(data) == DATA => {
                Some([system, data])
            }
            _ => None,
        }
    }

    /// What people know as this folder. macOS shows both volumes of the startup disk as one.
    pub fn volumes(&self, folder: u32) -> Vec<u32> {
        match self.startup() {
            Some(both) if both[0] == folder => both.into(),
            _ => vec![folder],
        }
    }

    /// Used space on the startup disk. A folder can't be compared with the drive it is on.
    pub fn startup_used(&self) -> Option<u64> {
        let (capacity, free) = self.capacity?;
        let first = *self.roots.first()?;
        (self.name(first) == "/").then(|| capacity.saturating_sub(free))
    }

    /// The folder at `path`, or the closest known one above it with `false`.
    pub fn locate(&self, path: &Path) -> Option<(u32, bool)> {
        let mut best: Option<(bool, usize, u32)> = None;
        for &root in &self.roots {
            // Shortening both startup volumes to the same path would match the Data volume twice.
            if Path::new(self.name(root)) == path {
                return Some((root, true));
            }
            let base = short(Path::new(self.name(root)));
            let Ok(rest) = short(path).strip_prefix(base) else {
                continue;
            };
            let (mut id, mut depth, mut exact) = (root, base.iter().count(), true);
            for part in rest {
                let next = self[id]
                    .children()
                    .find(|&child| self[child].dir() && self.name(child) == part);
                let Some(next) = next else {
                    exact = false;
                    break;
                };
                id = next;
                depth += 1;
            }
            best = best.max(Some((exact, depth, id)));
        }
        best.map(|(exact, _, id)| (id, exact))
    }

    /// One folder as if only that was scanned, and which folders in it have to be read again for
    /// that, because some of their files were counted outside.
    pub fn only(&self, folder: u32, path: &Path) -> (Self, Vec<Change>) {
        let mut only = Self {
            roots: vec![0],
            devices: vec![self.device(folder)],
            keep: self.keep,
            scanned: self.scanned,
            event: self.event,
            stopped: self.stopped,
            ..Default::default()
        };
        let mut order = vec![(folder, 0)];
        let mut i = 0;
        while let Some(&(id, parent)) = order.get(i) {
            let name = if i == 0 {
                path.as_os_str()
            } else {
                self.name(id)
            };
            let children = self[id].children();
            let first = order.len() as u32;
            only.nodes.push(Node {
                parent,
                name: only.names.len() as u32,
                children: (first, first + children.len() as u32),
                ..self[id]
            });
            only.names.extend_from_slice(name.as_bytes());
            order.extend(children.map(|child| (child, i as u32)));
            i += 1;
        }
        let share = order.len() as f64 / self.nodes.len() as f64;
        only.elapsed = self.elapsed.mul_f64(share);
        let folders = only.nodes.iter().filter(|n| n.dir());
        let folders: HashSet<_> = folders.map(|n| n.inode).collect();
        let links = self.links.iter();
        let links = links
            .filter(|((device, _), owner)| *device == only.devices[0] && folders.contains(owner));
        only.links = links.map(|(&link, &owner)| (link, owner)).collect();
        let errors = self.errors.iter();
        let errors = errors.filter(|(at, _)| short(at).starts_with(short(path)));
        only.errors = errors.cloned().collect();
        let again = (0..only.nodes.len() as u32).filter(|&id| only[id].unread & ELSEWHERE != 0);
        let again = again.map(|id| Change {
            path: only.path(id),
            deep: false,
        });
        let again = again.collect();
        (only, again)
    }

    /// Only folders and files from this size, and in every folder one group of everything smaller.
    /// That is enough to compare a later scan with.
    pub fn outline(&self, least: u64) -> Self {
        let mut outline = Self {
            roots: (0..self.roots.len() as u32).collect(),
            devices: self.devices.clone(),
            keep: least,
            scanned: self.scanned,
            ..Default::default()
        };
        let roots = self.roots.iter().zip(0..);
        let root = |(&id, parent): (&u32, u32)| (Some(id), Node { parent, ..self[id] });
        let mut order: Vec<(Option<u32>, Node)> = roots.map(root).collect();
        let mut i = 0;
        while let Some(&(id, node)) = order.get(i) {
            let first = order.len() as u32;
            if let Some(id) = id.filter(|_| node.dir()) {
                let mut rest = Node {
                    parent: i as u32,
                    kind: Kind::Other,
                    ty: Type::Small,
                    inode: 0,
                    bytes: 0,
                    amount: 0,
                    copied: 0,
                    ..node
                };
                for child in self[id].children() {
                    let mut node = self[child];
                    if node.bytes < least || node.ty == Type::Small {
                        rest.add(&node);
                    } else {
                        node.parent = i as u32;
                        order.push((Some(child), node));
                    }
                }
                if rest.bytes > 0 {
                    order.push((None, rest));
                }
            }
            outline.nodes.push(Node {
                name: outline.names.len() as u32,
                children: (first, order.len() as u32),
                // The numbers for these can change with every version.
                what: What::NOTHING,
                unread: 0,
                ..node
            });
            let name = id.map_or(OsStr::new(""), |id| self.name(id));
            outline.names.extend_from_slice(name.as_bytes());
            i += 1;
        }
        outline.finish()
    }

    /// Tells something apart from the rest of its folder, and from anything that takes its name
    /// later.
    fn key(&self, id: u32) -> (u64, Option<Kind>, &OsStr) {
        let node = &self[id];
        let small = (node.ty == Type::Small).then_some(node.kind);
        (node.inode, small, self.name(id))
    }

    /// Where everything in `old` is in this index, by id.
    pub fn follow(&self, old: &Index) -> Vec<u32> {
        let mut moved = vec![GONE; old.nodes.len()];
        for (&before, device) in old.roots.iter().zip(&old.devices) {
            let same =
                |&(&after, on): &(&u32, &u32)| on == device && self.name(after) == old.name(before);
            if let Some((&after, _)) = self.roots.iter().zip(&self.devices).find(same) {
                moved[before as usize] = after;
            }
        }
        for (before, node) in old.nodes.iter().enumerate() {
            let after = moved[before];
            if after == GONE || !node.dir() {
                continue;
            }
            // Folders list their contents in the same order until something changes.
            let mut range = self[after].children();
            let mut others = HashMap::new();
            for child in node.children() {
                let key = old.key(child);
                let next = range.start;
                if next < range.end && self.key(next) == key {
                    moved[child as usize] = next;
                    range.start += 1;
                    continue;
                }
                if others.is_empty() {
                    others = self[after]
                        .children()
                        .map(|id| (self.key(id), id))
                        .collect();
                }
                if let Some(&hit) = others.get(&key) {
                    moved[child as usize] = hit;
                    range.start = hit + 1;
                }
            }
        }
        moved
    }

    /// Adds up every folder and picks out what each page lists.
    pub(crate) fn finish(mut self) -> Self {
        self.totals = Default::default();
        self.by_kind = Default::default();
        self.small = Default::default();
        self.files = 0;
        self.large.clear();
        self.highlights.clear();
        self.suggestions.clear();
        self.stalled = 0;
        for n in self.nodes.iter_mut().filter(|n| n.dir()) {
            n.bytes = 0;
            n.amount = 0;
            n.copied = 0;
            if !n.children().is_empty() {
                n.changed = 0;
            }
            n.unread &= UNREAD | ELSEWHERE;
            if n.ty == Type::Pending {
                n.unread = UNREAD;
            }
        }
        // Every folder comes before its contents, so going backwards completes each one in time.
        for i in (0..self.nodes.len()).rev() {
            let n = self.nodes[i];
            let id = i as u32;
            let top = n.parent == id || self[n.parent].plain();
            if !n.dir() {
                self.files += n.files();
                if n.ty == Type::File && n.bytes >= LARGE {
                    self.large.push(id)
                }
            }
            if n.ty == Type::Pending {
                self.stalled += 1;
            }
            // A folder of one kind stands for everything inside it.
            if top && !n.plain() {
                let kind = n.kind as usize;
                self.totals[kind] += n.bytes;
                if n.ty == Type::Small {
                    self.small[kind].0 += n.files();
                    self.small[kind].1 += n.bytes;
                } else if n.bytes > 0 {
                    self.by_kind[kind].push(id)
                }
            }
            if n.parent != id {
                let parent = &mut self.nodes[n.parent as usize];
                parent.bytes += n.bytes;
                parent.amount += n.files();
                parent.copied = parent.copied.saturating_add(n.copied);
                parent.changed = parent.changed.max(n.changed);
                if n.incomplete() {
                    parent.unread |= INSIDE;
                }
            }
        }
        let nodes = &self.nodes;
        let largest = |&id: &u32| nodes[id as usize].rank();
        self.large.sort_unstable_by_key(largest);
        self.by_kind
            .par_iter_mut()
            .for_each(|ids| ids.sort_unstable_by_key(largest));
        self.suggest();
        self.find_projects();
        self.highlight();
        self.measure();
        self
    }

    fn suggest(&mut self) {
        let ids = self.by_kind.iter().flatten().copied();
        self.suggestions = ids.filter(|&id| self.suggested(id)).collect();
        let nodes = &self.nodes;
        self.suggestions
            .sort_unstable_by_key(|&id| nodes[id as usize].rank());
    }

    fn suggested(&self, id: u32) -> bool {
        // Anything smaller isn't worth the time it takes to look at.
        self[id].bytes >= LISTED
            && self[id].what.known().is_some_and(|known| {
                known.back != Back::Keep && (!known.project || self.for_a_project(id))
            })
    }

    /// Whether a folder is part of something someone works on, and not of an installed tool, which
    /// needs it.
    fn for_a_project(&self, id: u32) -> bool {
        let mut id = self[id].parent;
        loop {
            let parent = self[id].parent;
            // Tools are in `bin` and `lib`, also in Homebrew's own repository.
            if Path::new(self.name(id)).ends_with("lib")
                && (parent == id || self[parent].children().any(|i| self.name(i) == "bin"))
            {
                return false;
            }
            if self[id].what.checkout() {
                return true;
            }
            let mut names = Path::new(self.name(id)).iter();
            if names.any(|name| name == "Library" || name.as_bytes().starts_with(b".")) {
                return false;
            }
            if parent == id {
                return true;
            }
            id = parent;
        }
    }

    fn find_projects(&mut self) {
        let all = 0..self.nodes.len() as u32;
        let hidden = |&id: &u32| {
            let around = &self[self[id].parent];
            self.name(id) == ".git" && !around.plain() && around.kind != Kind::Trash
        };
        let hidden = all.clone().filter(hidden).map(|id| self[id].parent);
        self.hidden = hidden.collect();
        let found: Vec<_> = all.filter(|&id| self[id].what.checkout()).collect();
        self.projects = found
            .into_par_iter()
            .map(|id| (id, self.project(id)))
            .collect();
    }

    /// Whether a folder is there for the worktrees in it. Tools that make those give each project
    /// such a folder, with every worktree right in it or in one more folder of its own.
    pub fn for_worktrees(&self, id: u32) -> bool {
        let (mut trees, mut others, mut bytes) = (0, 0, 0);
        for (&found, project) in &self.projects {
            let around = self[found].parent;
            let alone = self[around].children().len() == 1;
            if around != id && !(alone && self[around].parent == id) {
                continue;
            }
            if project.worktree {
                trees += 1;
                bytes += self[found].bytes;
            } else {
                others += 1;
            }
        }
        // Where someone keeps their projects, a few worktrees can be next to them.
        trees > 1 && trees > 4 * others && self[id].plain() && bytes > self[id].bytes / 2
    }

    /// What takes the space in a folder, and when someone last worked on it.
    pub fn project(&self, root: u32) -> Project {
        let mut project = Project {
            worktree: self[root].what == What::WORKTREE,
            ..Default::default()
        };
        let mut usage = [0; KINDS.len()];
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            let n = &self[id];
            if n.what.checkout() && id != root {
                project.nested.push(id);
                continue;
            }
            if n.plain() {
                pending.extend(n.children());
                continue;
            }
            usage[n.kind as usize] += n.bytes;
            let made = n.what.known().is_some_and(|known| known.project);
            if made && n.bytes > 0 && !n.incomplete() {
                project.generated.push(id);
                project.generated_bytes += n.bytes;
            }
            if !made && n.kind != Kind::Git {
                project.changed = project.changed.max(n.changed);
            }
        }
        project.usage = KINDS
            .into_iter()
            .zip(usage)
            .filter(|&(_, n)| n > 0)
            .collect();
        project.usage.sort_unstable_by_key(|&(_, n)| Reverse(n));
        project.usage.truncate(2);
        project
    }

    /// Splits the biggest folders until what's left are projects and recognisable things.
    fn highlight(&mut self) {
        let total = self.total();
        let mut pending = self.roots.clone();
        while let Some(id) = pending.pop() {
            let n = &self[id];
            if n.bytes == 0 || n.ty == Type::Small {
                continue;
            }
            let (mut loose, mut little) = (0, 0);
            for child in n.children().map(|child| &self[child]) {
                if child.ty == Type::Small {
                    loose += child.bytes;
                } else if child.bytes < total / 100 {
                    little += child.bytes;
                }
            }
            // Nobody sees what a folder takes from a long list of little things that were in it.
            let split = n.parent == id
                || n.children().len() == 1
                || (n.bytes > total / 22 && loose + little < n.bytes / 2);
            let project = self.projects.contains_key(&id);
            if split && loose < n.bytes && n.plain() && !project {
                pending.extend(n.children());
            } else {
                self.highlights.push(id)
            }
        }
        let nodes = &self.nodes;
        self.highlights
            .sort_unstable_by_key(|&id| nodes[id as usize].rank());
    }

    fn measure(&mut self) {
        self.capacity = None;
        self.system_and_data = None;
        let Some(&first) = self.roots.first() else {
            return;
        };
        if self.devices.iter().any(|&d| d != self.devices[0]) {
            return;
        }
        self.capacity = mac::capacity(Path::new(self.name(first)));
        if self.startup().is_some()
            && let Some(used) = self.startup_used()
        {
            self.system_and_data = mac::volume_used(Path::new("/"))
                .zip(mac::volume_used(Path::new(DATA)))
                .and_then(|(a, b)| a.checked_add(b))
                .filter(|&both| both <= used);
        }
    }
}

/// A path without its leading slash, or the volume that macOS hides from people.
pub(crate) fn short(path: &Path) -> &Path {
    path.strip_prefix(DATA)
        .or_else(|_| path.strip_prefix("/"))
        .unwrap_or(path)
}

pub(crate) fn name<'a>(nodes: &[Node], names: &'a [u8], i: usize) -> &'a OsStr {
    let end = nodes.get(i + 1).map_or(names.len(), |n| n.name as usize);
    OsStr::from_bytes(&names[nodes[i].name as usize..end])
}

/// The small files of one folder, read when it is opened.
#[derive(Clone, Default)]
pub struct Small {
    pub(crate) folder: u32,
    pub(crate) nodes: Vec<Node>,
    pub(crate) names: Vec<u8>,
}

/// The index as a window shows it, with every file in the open folder.
#[derive(Clone, Default)]
pub struct Listing {
    pub index: Arc<Index>,
    small: Small,
    /// `small` was read after `index` was made.
    current: bool,
}

impl std::ops::Deref for Listing {
    type Target = Index;
    fn deref(&self) -> &Index {
        &self.index
    }
}

impl std::ops::Index<u32> for Listing {
    type Output = Node;
    fn index(&self, id: u32) -> &Node {
        match (id as usize).checked_sub(self.index.nodes.len()) {
            Some(i) => &self.small.nodes[i],
            None => &self.index[id],
        }
    }
}

impl Listing {
    pub fn new(index: Arc<Index>) -> Self {
        Self {
            index,
            ..Default::default()
        }
    }

    /// Moves to a newer index. Returns where an id from before is now, unless it is gone. An
    /// empty `moved` means that ids stay the same.
    pub fn update(
        &mut self,
        index: Arc<Index>,
        moved: Vec<u32>,
    ) -> impl Fn(u32) -> Option<u32> + use<> {
        let find = move |id: u32| match moved.get(id as usize) {
            Some(&id) => Some(id).filter(|&id| id != GONE),
            None => moved.is_empty().then_some(id),
        };
        let folder = find(self.small.folder).filter(|_| !self.small.nodes.is_empty());
        match folder {
            Some(folder) => {
                self.small.folder = folder;
                for file in &mut self.small.nodes {
                    file.parent = find(file.parent).unwrap_or(folder);
                }
            }
            None => self.small = Small::default(),
        }
        let before = self.index.nodes.len() as u32;
        let after = index.nodes.len() as u32;
        self.index = index;
        self.current = false;
        move |id| match id.checked_sub(before) {
            Some(small) => folder.map(|_| after + small),
            None => find(id),
        }
    }

    /// Whether `small_files` should read this folder, because `contents` can't list them yet or
    /// they may have changed.
    pub fn outdated(&self, folder: u32) -> bool {
        let here = self.small.folder == folder;
        let mut children = self.children(folder);
        let counted = children.any(|id| self.index[id].ty == Type::Small);
        (counted || here && !self.small.nodes.is_empty()) && !(here && self.current)
    }

    /// Lists the files of one folder that the index only counts. Returns where an id from before
    /// is now, unless it is gone.
    pub fn show(&mut self, small: Small) -> impl Fn(u32) -> Option<u32> + use<> {
        let first = self.index.nodes.len() as u32;
        let old = std::mem::replace(&mut self.small, small);
        self.current = true;
        let mut now = HashMap::new();
        if old.folder == self.small.folder {
            now.extend(self.small.files(first));
        }
        let moved: Vec<_> = old
            .files(first)
            .map(|(file, _)| now.get(&file).copied())
            .collect();
        move |id| match id.checked_sub(first) {
            Some(i) => moved.get(i as usize).copied().flatten(),
            None => Some(id),
        }
    }

    /// The folders around something, the closest first.
    pub fn above(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let up = |&id: &u32| Some(self[id].parent).filter(|&parent| parent != id);
        std::iter::successors(up(&id), up)
    }

    fn children(&self, folder: u32) -> impl Iterator<Item = u32> + '_ {
        let volumes = self.index.volumes(folder).into_iter();
        volumes.flat_map(|id| self.index[id].children())
    }

    /// What is in a folder, in no particular order.
    pub fn contents(&self, folder: u32) -> Vec<u32> {
        let children = self.children(folder);
        if self.small.folder != folder || self.small.nodes.is_empty() {
            return children.collect();
        }
        children
            .filter(|&id| self.index[id].ty != Type::Small)
            .chain(
                self.small
                    .files(self.index.nodes.len() as u32)
                    .map(|(_, id)| id),
            )
            .collect()
    }

    pub fn name(&self, id: u32) -> &OsStr {
        match (id as usize).checked_sub(self.index.nodes.len()) {
            Some(i) => name(&self.small.nodes, &self.small.names, i),
            None => self.index.name(id),
        }
    }

    pub fn path(&self, id: u32) -> PathBuf {
        if (id as usize) < self.index.nodes.len() {
            return self.index.path(id);
        }
        self.index.path(self[id].parent).join(self.name(id))
    }

    pub fn device(&self, id: u32) -> u32 {
        if (id as usize) < self.index.nodes.len() {
            return self.index.device(id);
        }
        self.index.device(self[id].parent)
    }
}

impl Small {
    /// The inode and name of each file, with its id.
    fn files(&self, first: u32) -> impl Iterator<Item = ((u64, &OsStr), u32)> {
        let file = |i: usize| (self.nodes[i].inode, name(&self.nodes, &self.names, i));
        (0..self.nodes.len()).map(move |i| (file(i), first + i as u32))
    }
}

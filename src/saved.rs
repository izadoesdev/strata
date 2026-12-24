//! What Strata keeps between launches: the last scan of each place, and the hashes of large files.
use crate::{
    index::{Checkout, Index, Node, Type, UNREAD, name},
    kind::KINDS,
    mac::watch::log_id,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::Duration,
};

const FORMAT: &[u8] = b"strata scan 1\n";
/// How many places to remember.
const PLACES: usize = 8;

/// The folder for what Strata keeps, if nobody else can read or change it.
pub fn folder() -> Option<PathBuf> {
    let folder = if cfg!(test) {
        std::env::temp_dir().join(format!("strata-caches-{}", std::process::id()))
    } else {
        std::env::home_dir()?.join("Library/Caches/dev.izadoes.strata")
    };
    private(&folder).then_some(folder)
}

fn private(folder: &Path) -> bool {
    let made = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder);
    // SAFETY: It takes no arguments and cannot fail.
    let me = unsafe { libc::geteuid() };
    made.is_ok()
        && folder
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.uid() == me && m.mode() & 0o077 == 0)
}

/// The last scan of these places, if the same drives are still there.
pub fn load(folder: &Path, paths: &[PathBuf]) -> Option<Index> {
    let data = fs::read(folder.join(file_name(paths))).ok()?;
    decode(Bytes(data.strip_prefix(FORMAT)?)).map(Index::finish)
}

pub fn save(folder: &Path, paths: &[PathBuf], index: &Index) -> io::Result<()> {
    let to = folder.join(file_name(paths));
    let part = to.with_extension(format!("{}.part", std::process::id()));
    let written = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)
        .and_then(|mut file| file.write_all(&encode(index)))
        .and_then(|()| fs::rename(&part, &to));
    if written.is_err() {
        fs::remove_file(&part).ok();
    }
    tidy(folder);
    written
}

/// Forgets the oldest scans, files that were never finished and ones no longer used.
fn tidy(folder: &Path) {
    let with = |extension: &str| {
        let items = fs::read_dir(folder).into_iter().flatten().flatten();
        let mut found: Vec<_> = items
            .filter(|item| item.path().extension().is_some_and(|e| e == extension))
            .filter_map(|item| Some((item.metadata().ok()?.modified().ok()?, item.path())))
            .collect();
        found.sort_unstable();
        found
    };
    let hour = Duration::from_secs(3600);
    let unfinished = with("part").into_iter();
    let unfinished = unfinished.filter(|(time, _)| time.elapsed().is_ok_and(|age| age > hour));
    for (_, path) in with("scan")
        .into_iter()
        .rev()
        .skip(PLACES)
        .chain(unfinished)
    {
        fs::remove_file(path).ok();
    }
    // Strata 0.1 kept its hashes in a database.
    for old in ["sqlite3", "sqlite3-shm", "sqlite3-wal"] {
        fs::remove_file(folder.join("hashes").with_extension(old)).ok();
    }
}

fn file_name(paths: &[PathBuf]) -> String {
    let real = |path: &PathBuf| path.canonicalize().unwrap_or_else(|_| path.clone());
    let mut paths: Vec<_> = paths.iter().map(real).collect();
    paths.sort_unstable();
    paths.dedup();
    let mut hash = Sha256::new();
    for path in paths {
        hash.update(path.as_os_str().as_bytes());
        hash.update([0]);
    }
    let hash = hash.finalize();
    format!(
        "{:016x}.scan",
        u64::from_be_bytes(*hash.first_chunk().unwrap())
    )
}

/// Writes folders before what's in them, level by level, so that nothing needs an id.
fn encode(index: &Index) -> Vec<u8> {
    let mut order = index.roots.clone();
    let mut i = 0;
    while let Some(&id) = order.get(i) {
        order.extend(index[id].children());
        i += 1;
    }
    let mut out = Vec::with_capacity(order.len() * 16);
    out.extend_from_slice(FORMAT);
    for n in [
        index.event,
        index.scanned,
        index.elapsed.as_millis() as u64,
        index.keep,
        index.roots.len() as u64,
    ] {
        number(&mut out, n);
    }
    for &device in &index.devices {
        number(&mut out, device.into());
        out.extend_from_slice(&log_id(device).unwrap_or_default());
    }
    number(&mut out, order.len() as u64);
    let mut inode = 0;
    for id in order {
        let node = &index[id];
        let exclusive = index.exclusive.get(&id);
        let checkout = match node.checkout {
            None => 0,
            Some(Checkout::Repository) => 1,
            Some(Checkout::Worktree) => 2,
        };
        let flags = [
            (node.kind as u64, 4),
            (node.ty as u64, 3),
            (checkout, 2),
            (u64::from(node.unread & UNREAD), 1),
            (exclusive.is_some().into(), 1),
        ];
        number(
            &mut out,
            flags.iter().rev().fold(0, |all, (n, bits)| all << bits | n),
        );
        out.extend_from_slice(&node.last.to_le_bytes());
        if node.dir() {
            number(&mut out, node.children().len() as u64);
        } else {
            number(&mut out, node.bytes);
            number(&mut out, node.amount);
        }
        if node.ty != Type::Small {
            difference(&mut out, &mut inode, node.inode);
            text(&mut out, index.name(id).as_bytes());
        }
        if let Some(&bytes) = exclusive {
            number(&mut out, bytes);
        }
    }
    let mut links: Vec<_> = index.links.iter().collect();
    links.sort_unstable();
    number(&mut out, links.len() as u64);
    let (mut inode, mut owner) = (0, 0);
    for (&(device, link), &folder) in links {
        let root = index.devices.iter().position(|&d| d == device);
        number(&mut out, root.unwrap_or_default() as u64);
        difference(&mut out, &mut inode, link);
        difference(&mut out, &mut owner, folder);
    }
    number(&mut out, index.errors.len() as u64);
    for (path, reason) in &index.errors {
        text(&mut out, path.as_os_str().as_bytes());
        text(&mut out, reason.as_bytes());
    }
    out
}

fn decode(mut data: Bytes) -> Option<Index> {
    let mut index = Index {
        event: data.number()?,
        scanned: data.number()?,
        elapsed: Duration::from_millis(data.number()?),
        keep: data.number()?,
        ..Default::default()
    };
    let roots = data.count()?;
    let mut logs = vec![];
    for id in 0..roots as u32 {
        index.roots.push(id);
        index.devices.push(data.number()?.try_into().ok()?);
        logs.push(data.take(16)?);
    }
    let count = data.count()?;
    index.nodes.reserve_exact(count);
    // The folder that this node is in, and where the contents of the next folder start.
    let (mut parent, mut next) = (0, roots);
    let mut inode = 0;
    for id in 0..count {
        while id >= roots && id >= index.nodes.get(parent)?.children.1 as usize {
            parent += 1;
        }
        let mut flags = data.number()?;
        let mut part = |bits: u32| {
            let n = flags & ((1 << bits) - 1);
            flags >>= bits;
            n
        };
        let kind = *KINDS.get(part(4) as usize)?;
        let ty = *TYPES.get(part(3) as usize)?;
        let checkout = match part(2) {
            0 => None,
            1 => Some(Checkout::Repository),
            _ => Some(Checkout::Worktree),
        };
        let unread = part(1) as u8;
        let exclusive = part(1) == 1;
        let mut node = Node {
            bytes: 0,
            amount: 0,
            inode: 0,
            parent: if id < roots { id } else { parent } as u32,
            name: index.names.len() as u32,
            last: u32::from_le_bytes(*data.take(4)?.first_chunk()?),
            children: (0, 0),
            kind,
            ty,
            checkout,
            unread,
        };
        if node.dir() {
            let children = data.number()?;
            node.children.0 = next as u32;
            next = next
                .checked_add(children.try_into().ok()?)
                .filter(|&n| n <= count)?;
            node.children.1 = next as u32;
        } else {
            node.bytes = data.number()?;
            node.amount = data.number()?;
        }
        if ty != Type::Small {
            node.inode = data.difference(&mut inode)?;
            index.names.extend_from_slice(data.text()?);
        }
        if exclusive {
            index.exclusive.insert(id as u32, data.number()?);
        }
        index.nodes.push(node);
    }
    if next != count {
        return None;
    }
    // Drives get new numbers when they are connected again, and a log can start over.
    for (id, log) in logs.into_iter().enumerate() {
        let info = fs::metadata(name(&index.nodes, &index.names, id)).ok()?;
        if info.ino() != index.nodes[id].inode {
            return None;
        }
        index.devices[id] = info.dev() as u32;
        if log_id(index.devices[id]).is_none_or(|now| now != log) {
            index.event = 0;
        }
    }
    let (mut inode, mut owner) = (0, 0);
    for _ in 0..data.count()? {
        let device = *index.devices.get(data.number()? as usize)?;
        let link = (device, data.difference(&mut inode)?);
        index.links.insert(link, data.difference(&mut owner)?);
    }
    for _ in 0..data.count()? {
        let path = std::ffi::OsStr::from_bytes(data.text()?).into();
        let reason = str::from_utf8(data.text()?).ok()?.to_owned();
        index.errors.push((path, reason));
    }
    data.0.is_empty().then_some(index)
}

/// In the order of their numbers.
const TYPES: [Type; 6] = [
    Type::Pending,
    Type::Folder,
    Type::File,
    Type::Small,
    Type::Linked,
    Type::Offline,
];

/// Seven bits at a time, so that small numbers take a single byte.
fn number(out: &mut Vec<u8>, mut n: u64) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

/// How far a number is from the last one, which is short for things made together.
fn difference(out: &mut Vec<u8>, last: &mut u64, n: u64) {
    let by = n.wrapping_sub(*last) as i64;
    number(out, (by << 1 ^ by >> 63) as u64);
    *last = n;
}

fn text(out: &mut Vec<u8>, text: &[u8]) {
    number(out, text.len() as u64);
    out.extend_from_slice(text);
}

/// The part of a file that is left to read.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn number(&mut self) -> Option<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = self.0.split_first()?;
            self.0 = rest;
            n |= u64::from(byte & 127) << shift;
            if byte < 128 {
                return Some(n);
            }
        }
        None
    }

    /// How many items follow. Each takes at least a byte, so a damaged file can't ask for more
    /// memory than its own size.
    fn count(&mut self) -> Option<usize> {
        let count = self.number()?.try_into().ok()?;
        (count <= self.0.len()).then_some(count)
    }

    fn difference(&mut self, last: &mut u64) -> Option<u64> {
        let n = self.number()?;
        *last = last.wrapping_add(n >> 1 ^ (n & 1).wrapping_neg());
        Some(*last)
    }

    fn text(&mut self) -> Option<&'a [u8]> {
        let count = self.count()?;
        self.take(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scan::scan, testing};
    use std::sync::Arc;

    #[test]
    fn a_saved_scan_comes_back_the_same_or_not_at_all() {
        let root = testing::folder("saved");
        let (files, kept) = (root.join("files"), root.join("kept"));
        let folder = files.join("repo/node_modules/dep");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(files.join("repo/.git")).unwrap();
        fs::write(files.join("repo/.git/HEAD"), b"ref").unwrap();
        fs::write(files.join("repo/r\u{e9}sum\u{e9}.pdf"), vec![1; 9000]).unwrap();
        fs::write(folder.join("one"), vec![1; 5000]).unwrap();
        fs::hard_link(folder.join("one"), files.join("two")).unwrap();
        assert!(private(&kept));
        let paths = [files.clone(), root.join("missing")];
        let index = scan(&paths, Some(6000), &Arc::default(), None).unwrap();
        save(&kept, &paths, &index).unwrap();
        let loaded = load(&kept, &paths).unwrap();
        let ids = |index: &Index| -> Vec<_> {
            let mut all: Vec<_> = (0..index.nodes.len() as u32)
                .map(|id| {
                    let n = &index[id];
                    let numbers = (n.bytes, n.amount, n.inode, n.last, n.children().len());
                    (
                        index.path(id),
                        numbers,
                        format!("{:?}", (n.kind, n.ty, n.checkout)),
                    )
                })
                .collect();
            all.sort_unstable();
            all
        };
        assert_eq!(ids(&loaded), ids(&index));
        assert_eq!(
            (loaded.links, loaded.errors),
            (index.links.clone(), index.errors.clone())
        );
        assert_eq!((loaded.scanned, loaded.keep), (index.scanned, 6000));
        assert!(load(&kept, &paths[..1]).is_none());

        // A file that was cut short or damaged is never shown, and never a crash.
        let path = kept.join(file_name(&paths));
        let data = fs::read(&path).unwrap();
        for end in 0..data.len() {
            fs::write(&path, &data[..end]).unwrap();
            assert!(load(&kept, &paths).is_none());
        }
        for i in 0..data.len() {
            let mut damaged = data.clone();
            damaged[i] ^= 0x55;
            decode(Bytes(damaged.strip_prefix(FORMAT).unwrap_or_default())).map(Index::finish);
        }

        // The same place can hold another drive.
        fs::write(&path, &data).unwrap();
        fs::rename(&files, root.join("other")).unwrap();
        fs::create_dir(&files).unwrap();
        assert!(load(&kept, &paths).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_a_private_folder_is_used() {
        let root = testing::folder("private");
        let shared = root.join("shared");
        fs::create_dir(&shared).unwrap();
        let everyone = <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755);
        fs::set_permissions(&shared, everyone).unwrap();
        std::os::unix::fs::symlink(&shared, root.join("link")).unwrap();
        assert!(!private(&shared) && !private(&root.join("link")));
        assert!(private(&root.join("new")));
        fs::remove_dir_all(root).unwrap();
    }
}

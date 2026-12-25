//! What Strata keeps between launches: the last scan of each place, and the hashes of large files.
use crate::{
    index::{ELSEWHERE, Index, Node, Type, UNREAD},
    kind::KINDS,
    known::What,
    mac::watch::log_id,
    scan::{Change, Root, roots},
    text::unix_now,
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

/// Every version may know other things about what it finds, so each one reads everything itself.
const FORMAT: &[u8] = concat!("strata scan ", env!("CARGO_PKG_VERSION"), "\n").as_bytes();
/// How many places to remember.
const PLACES: usize = 8;
/// What was remembered about earlier days is worth something to later versions too.
const DAY_FORMAT: &[u8] = b"strata day 1\n";
/// How many days to remember.
const DAYS: usize = 60;

/// The folder for what Strata can find out again, if nobody else can read or change it.
pub fn folder() -> Option<PathBuf> {
    own("Caches")
}

/// The folder for what it can't.
pub fn support() -> Option<PathBuf> {
    own("Application Support")
}

fn own(place: &str) -> Option<PathBuf> {
    let library = if cfg!(test) {
        std::env::temp_dir().join(format!("strata-library-{}", std::process::id()))
    } else {
        std::env::home_dir()?.join("Library")
    };
    let folder = library.join(place).join("dev.izadoes.strata");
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

/// The last scan of these places, if they are still what they were.
pub fn load(folder: &Path, paths: &[PathBuf]) -> Option<Index> {
    read(folder, paths).map(Index::finish)
}

/// What the last scan of a place around this folder says about it, and the folders in it to read
/// again.
pub fn load_part(folder: &Path, path: &Path) -> Option<(Index, Vec<Change>)> {
    let root = roots(&[path.to_owned()], &mut vec![]).pop()?;
    let around = root.path.ancestors().skip(1);
    let index = around.filter_map(|around| read(folder, &[around.to_owned()]));
    let part = |index: Index| {
        let (id, exact) = index.locate(&root.path)?;
        let same = index[id].inode == root.inode && index.device(id) == root.device;
        (exact && same).then(|| index.only(id, &root.path))
    };
    let (index, again) = { index }.find_map(part)?;
    Some((index.finish(), again))
}

fn read(folder: &Path, paths: &[PathBuf]) -> Option<Index> {
    let data = fs::read(folder.join(file_name(paths))).ok()?;
    let roots = roots(paths, &mut vec![]);
    decode(Bytes(data.strip_prefix(FORMAT)?), &roots)
}

pub fn save(folder: &Path, paths: &[PathBuf], index: &Index) -> io::Result<()> {
    let written = replace(&folder.join(file_name(paths)), &encode(FORMAT, index));
    tidy(folder);
    written
}

/// Keeps what is known about the whole disk, if that hasn't been done today.
pub fn remember(outline: impl FnOnce() -> Index) {
    let Some(folder) = support() else {
        return;
    };
    let mut days = days(&folder);
    let today = unix_now() / 86_400;
    if days.last().is_some_and(|&(time, _)| time / 86_400 == today) {
        return;
    }
    let name = format!("{}.day", unix_now());
    replace(&folder.join(name), &encode(DAY_FORMAT, &outline())).ok();
    days.truncate((days.len() + 1).saturating_sub(DAYS));
    for (_, old) in days {
        fs::remove_file(old).ok();
    }
}

/// What was known about the whole disk by then, or as soon after as possible.
pub fn remembered(time: u32) -> Option<Index> {
    let days = days(&support()?);
    let path = comparison(&days, time.into(), unix_now())?;
    let data = fs::read(path).ok()?;
    let roots = roots(&["/".into()], &mut vec![]);
    decode(Bytes(data.strip_prefix(DAY_FORMAT)?), &roots).map(Index::finish)
}

/// A first scan must not compare with itself when someone asks about an earlier day.
fn comparison(days: &[(u64, PathBuf)], time: u64, now: u64) -> Option<&Path> {
    let day = days.iter().rfind(|&&(day, _)| day <= time);
    let earliest = days.first().filter(|(day, _)| day / 86_400 < now / 86_400);
    day.or(earliest).map(|(_, path)| path.as_path())
}

/// Every day that was remembered, by its time.
fn days(folder: &Path) -> Vec<(u64, PathBuf)> {
    let items = fs::read_dir(folder).into_iter().flatten().flatten();
    let day = |path: PathBuf| {
        let name = path.file_name()?.to_str()?.strip_suffix(".day")?;
        Some((name.parse().ok()?, path))
    };
    let mut days: Vec<_> = items.filter_map(|item| day(item.path())).collect();
    days.sort_unstable();
    days
}

/// Writes a new file next to this one and then puts it in its place, so that nobody ever reads
/// half of it.
pub fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    let part = path.with_extension(format!("{}.part", std::process::id()));
    let written = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)
        .and_then(|mut file| file.write_all(data))
        .and_then(|()| fs::rename(&part, path));
    if written.is_err() {
        fs::remove_file(&part).ok();
    }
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
fn encode(format: &[u8], index: &Index) -> Vec<u8> {
    let mut order = index.roots.clone();
    let mut i = 0;
    while let Some(&id) = order.get(i) {
        order.extend(index[id].children());
        i += 1;
    }
    let mut out = Vec::with_capacity(order.len() * 16);
    out.extend_from_slice(format);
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
        out.extend_from_slice(&log_id(device).unwrap_or_default());
    }
    number(&mut out, order.len() as u64);
    let mut inode = 0;
    for id in order {
        let node = &index[id];
        let flags = [
            (node.kind as u64, 4),
            (node.ty as u64, 3),
            ((node.unread & UNREAD != 0).into(), 1),
            ((node.unread & ELSEWHERE != 0).into(), 1),
            ((node.what != What::NOTHING).into(), 1),
            ((node.copied != 0 && !node.dir()).into(), 1),
        ];
        number(
            &mut out,
            flags.iter().rev().fold(0, |all, (n, bits)| all << bits | n),
        );
        if node.what != What::NOTHING {
            out.push(node.what.0);
        }
        out.extend_from_slice(&node.changed.to_le_bytes());
        // Most files are never changed after they are made.
        difference(&mut out, &mut node.changed.into(), node.created.into());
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
        if node.copied != 0 && !node.dir() {
            number(&mut out, node.copied.into());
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

/// `roots` are the places as they are now.
fn decode(mut data: Bytes, roots: &[Root]) -> Option<Index> {
    let mut index = Index {
        event: data.number()?,
        scanned: data.number()?,
        elapsed: Duration::from_millis(data.number()?),
        keep: data.number()?,
        ..Default::default()
    };
    if data.number()? != roots.len() as u64 {
        return None;
    }
    for (root, id) in roots.iter().zip(0..) {
        index.roots.push(id);
        // Drives get new numbers when they are connected again, and a log can start over.
        index.devices.push(root.device);
        let log = data.take(16)?;
        if log_id(root.device).is_none_or(|now| now != log) {
            index.event = 0;
        }
    }
    // The shortest is a group of small files.
    let count = data.count(7)?;
    index.nodes.reserve_exact(count);
    // The folder that this node is in, and where the contents of the next folder start.
    let (mut parent, mut next) = (0, roots.len());
    let mut inode = 0;
    for id in 0..count {
        while id >= roots.len() && id >= index.nodes.get(parent)?.children.1 as usize {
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
        let unread = (part(1) as u8 * UNREAD) | (part(1) as u8 * ELSEWHERE);
        let what = match part(1) {
            0 => What::NOTHING,
            _ => What::from_number(*data.take(1)?.first()?)?,
        };
        let copied = part(1) == 1;
        let changed = u32::from_le_bytes(*data.take(4)?.first_chunk()?);
        let created = data.difference(&mut changed.into())?;
        let mut node = Node {
            bytes: 0,
            amount: 0,
            inode: 0,
            parent: if id < roots.len() { id } else { parent } as u32,
            name: index.names.len() as u32,
            changed,
            created: created.try_into().ok()?,
            copied: 0,
            children: (0, 0),
            kind,
            ty,
            what,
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
            let name = data.text()?;
            // A damaged name could lead somewhere else.
            let same = match roots.get(id) {
                Some(root) => node.inode == root.inode && name == root.path.as_os_str().as_bytes(),
                None => !matches!(name, b"" | b"." | b"..") && !name.contains(&b'/'),
            };
            if !same {
                return None;
            }
            index.names.extend_from_slice(name);
        }
        if copied {
            node.copied = data.number()?.try_into().ok()?;
        }
        index.nodes.push(node);
    }
    if next != count {
        return None;
    }
    let (mut inode, mut owner) = (0, 0);
    for _ in 0..data.count(3)? {
        let device = *index.devices.get(data.number()? as usize)?;
        let link = (device, data.difference(&mut inode)?);
        index.links.insert(link, data.difference(&mut owner)?);
    }
    for _ in 0..data.count(2)? {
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

    /// How many items follow, when each takes at least this many bytes. A damaged file can't ask
    /// for much more memory than its own size.
    fn count(&mut self, least: usize) -> Option<usize> {
        let count = self.number()?.try_into().ok()?;
        (count <= self.0.len() / least).then_some(count)
    }

    fn difference(&mut self, last: &mut u64) -> Option<u64> {
        let n = self.number()?;
        *last = last.wrapping_add(n >> 1 ^ (n & 1).wrapping_neg());
        Some(*last)
    }

    fn text(&mut self) -> Option<&'a [u8]> {
        let count = self.count(1)?;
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
                    let numbers = (n.bytes, n.amount, n.inode, n.children().len());
                    let dates = (n.changed, n.created, n.copied);
                    (
                        index.path(id),
                        numbers,
                        format!("{:?}", (n.kind, n.ty, n.what, dates)),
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

        // It also answers for a folder inside.
        let repo = files.join("repo");
        assert!(load_part(&kept, &repo).is_none());
        let around = std::slice::from_ref(&files);
        save(
            &kept,
            around,
            &scan(around, None, &Arc::default(), None).unwrap(),
        )
        .unwrap();
        let (part, _) = load_part(&kept, &repo).unwrap();
        assert_eq!((part.path(0), part.files), (repo.clone(), 3));
        assert!(load_part(&kept, &files).is_none());
        fs::remove_file(kept.join(file_name(around))).unwrap();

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
            let data = Bytes(damaged.strip_prefix(FORMAT).unwrap_or_default());
            decode(data, &roots(&paths, &mut vec![])).map(Index::finish);
        }
        let mut astray = data.clone();
        let name = data.windows(3).position(|name| name == b"two").unwrap();
        astray[name..name + 3].copy_from_slice(b"../");
        fs::write(&path, astray).unwrap();
        assert!(load(&kept, &paths).is_none());

        // The same place can hold another drive.
        fs::write(&path, &data).unwrap();
        fs::rename(&files, root.join("other")).unwrap();
        fs::create_dir(&files).unwrap();
        assert!(load(&kept, &paths).is_none());

        // A link can lead somewhere else by the time a scan is saved.
        let link = [root.join("link")];
        std::os::unix::fs::symlink(root.join("other"), &link[0]).unwrap();
        let index = scan(&link, None, &Arc::default(), None).unwrap();
        save(&kept, &link, &index).unwrap();
        assert!(load(&kept, &link).is_some());
        fs::remove_file(&link[0]).unwrap();
        std::os::unix::fs::symlink(&files, &link[0]).unwrap();
        save(&kept, &link, &index).unwrap();
        assert!(load(&kept, &link).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn compares_with_an_earlier_day_or_leaves_it_to_file_dates() {
        let today = 10 * 86_400;
        let days = [
            (today - 86_400, "yesterday".into()),
            (today, "today".into()),
        ];
        let week = today - 7 * 86_400;
        assert_eq!(comparison(&days[1..], week, today), None);
        assert_eq!(comparison(&days, week, today), Some(Path::new("yesterday")));
        assert_eq!(comparison(&days, today, today), Some(Path::new("today")));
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

//! Reads everything a scan needs about a folder's contents in a few calls.
use super::{SF_DATALESS, SF_FIRMLINK};
use crate::scan::Entry;
use std::{
    ffi::{CStr, OsStr},
    fs::File,
    io,
    mem::offset_of,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::Path,
};

// sys/attr.h, sys/stat.h and sys/vnode.h values that libc leaves out.
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const ATTR_CMNEXT_CLONE_REFCNT: u32 = 0x1000;
const EF_MAY_SHARE_BLOCKS: u64 = 1;
const VREG: u32 = 1;
const VDIR: u32 = 2;

const COMMON: u32 = libc::ATTR_CMN_NAME
    | libc::ATTR_CMN_OBJTYPE
    | libc::ATTR_CMN_CRTIME
    | libc::ATTR_CMN_MODTIME
    | libc::ATTR_CMN_FLAGS
    | libc::ATTR_CMN_FILEID;
const FILE: u32 =
    libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE | libc::ATTR_FILE_DATALENGTH;
/// Finding out how many others share a file's space takes as long as everything else together, so
/// that is only asked about what someone may delete.
const SHARING: u32 = libc::ATTR_CMNEXT_EXT_FLAGS | ATTR_CMNEXT_CLONE_REFCNT;

// FSOPT_PACK_INVAL_ATTRS fixes the layout, but directory and file fields are alternatives.
#[derive(Clone, Copy)]
#[repr(C, packed(4))]
struct Record {
    length: u32,
    valid: libc::attribute_set_t,
    error: u32,
    name: libc::attrreference_t,
    kind: u32,
    created: libc::timespec,
    modified: libc::timespec,
    flags: u32,
    inode: u64,
    mount_or_links: u32,
}

/// What follows for a file.
#[derive(Clone, Copy)]
#[repr(C, packed(4))]
struct Sizes {
    allocated: u64,
    length: u64,
    clone: u64,
}

/// What follows that when it was asked.
#[derive(Clone, Copy)]
#[repr(C, packed(4))]
struct Sharing {
    flags: u64,
    copies: u32,
}

/// One reusable buffer for each scanning thread.
pub struct Reader(Vec<u8>);

impl Default for Reader {
    fn default() -> Self {
        Self(vec![0; 64 * 1024])
    }
}

impl Reader {
    /// Visits every file and folder in `path`, and returns how many couldn't be read. Links,
    /// other drives and folders that macOS shows in two places are left out.
    pub fn read(
        &mut self,
        path: &Path,
        sharing: bool,
        mut visit: impl FnMut(Entry<'_>),
    ) -> io::Result<u64> {
        let dir = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
            .open(path)?;
        let mut attrs = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: libc::ATTR_CMN_RETURNED_ATTRS | ATTR_CMN_ERROR | COMMON,
            volattr: 0,
            dirattr: libc::ATTR_DIR_MOUNTSTATUS,
            fileattr: FILE,
            forkattr: libc::ATTR_CMNEXT_CLONEID | if sharing { SHARING } else { 0 },
        };
        let mut failed = 0;
        let mut first = true;
        loop {
            // SAFETY: The folder, the list and the buffer all outlive this call.
            let count = unsafe {
                libc::getattrlistbulk(
                    dir.as_raw_fd(),
                    (&raw mut attrs).cast(),
                    self.0.as_mut_ptr().cast(),
                    self.0.len(),
                    (libc::FSOPT_PACK_INVAL_ATTRS | libc::FSOPT_ATTR_CMN_EXTENDED).into(),
                )
            };
            if count == 0 {
                return Ok(failed);
            }
            if count < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if first
                    && matches!(
                        err.raw_os_error(),
                        Some(libc::EINVAL | libc::ENOTSUP | libc::EOPNOTSUPP | libc::ENOSYS)
                    )
                {
                    return fallback(path, &dir, visit);
                }
                return Err(err);
            }
            first = false;
            let mut bytes = self.0.as_slice();
            for _ in 0..count {
                let len =
                    u32::from_ne_bytes(*bytes.first_chunk().ok_or(io::ErrorKind::InvalidData)?)
                        as usize;
                let (record, rest) = bytes
                    .split_at_checked(len)
                    .ok_or(io::ErrorKind::InvalidData)?;
                bytes = rest;
                match decode(record, &dir, sharing) {
                    Ok(Some(entry)) => visit(entry),
                    Ok(None) => {}
                    Err(_) => failed += 1,
                }
            }
        }
    }
}

/// Splits off the first part of a record.
///
/// # Safety
/// `T` can only have numbers, packed the way macOS does.
unsafe fn part<T: Copy>(bytes: &[u8]) -> io::Result<(T, &[u8])> {
    let (part, rest) = bytes
        .split_at_checked(size_of::<T>())
        .ok_or(io::ErrorKind::InvalidData)?;
    // SAFETY: `part` is as long as `T`, and any bytes are valid numbers.
    Ok((unsafe { part.as_ptr().cast::<T>().read_unaligned() }, rest))
}

fn decode<'a>(record: &'a [u8], dir: &File, sharing: bool) -> io::Result<Option<Entry<'a>>> {
    let invalid = io::ErrorKind::InvalidData;
    // SAFETY: Record, Sizes and Sharing are packed numbers.
    let (r, rest) = unsafe { part::<Record>(record)? };
    if r.error != 0 || r.valid.commonattr & libc::ATTR_CMN_NAME == 0 {
        return Err(invalid.into());
    }
    let start = offset_of!(Record, name) + r.name.attr_dataoffset as u32 as usize;
    let name = record
        .get(start..start + r.name.attr_length as usize)
        .and_then(|s| CStr::from_bytes_with_nul(s).ok())
        .ok_or(invalid)?;
    if r.valid.commonattr & COMMON != COMMON
        || (r.kind == VDIR && r.valid.dirattr & libc::ATTR_DIR_MOUNTSTATUS == 0)
        || (r.kind == VREG && r.valid.fileattr & FILE != FILE)
    {
        return stat(dir, dir.metadata()?.dev(), name);
    }
    let mut entry = Entry {
        name: OsStr::from_bytes(name.to_bytes()),
        dir: r.kind == VDIR,
        allocated: 0,
        size: 0,
        links: 1,
        inode: r.inode,
        created: r.created.tv_sec,
        modified: r.modified.tv_sec,
        offline: r.flags & SF_DATALESS != 0,
        clone: r.inode,
        copies: 1,
        partly: false,
    };
    match r.kind {
        VDIR if r.mount_or_links == 0 && r.flags & SF_FIRMLINK == 0 => {}
        VREG => {
            // SAFETY: As above.
            let (sizes, rest) = unsafe { part::<Sizes>(rest)? };
            entry.links = r.mount_or_links;
            entry.allocated = sizes.allocated;
            entry.size = sizes.length;
            if r.valid.forkattr & libc::ATTR_CMNEXT_CLONEID != 0 {
                entry.clone = sizes.clone;
            }
            if sharing && r.valid.forkattr & SHARING == SHARING {
                // SAFETY: As above.
                let (sharing, _) = unsafe { part::<Sharing>(rest)? };
                entry.copies = sharing.copies;
                entry.partly = sharing.flags & EF_MAY_SHARE_BLOCKS != 0;
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(entry))
}

fn fallback(path: &Path, dir: &File, mut visit: impl FnMut(Entry<'_>)) -> io::Result<u64> {
    let device = dir.metadata()?.dev();
    let mut failed = 0;
    for item in std::fs::read_dir(path)? {
        let Ok(item) = item else {
            failed += 1;
            continue;
        };
        let name = std::ffi::CString::new(item.file_name().as_bytes())?;
        match stat(dir, device, &name) {
            Ok(Some(entry)) => visit(entry),
            Ok(None) => {}
            Err(_) => failed += 1,
        }
    }
    Ok(failed)
}

fn stat<'a>(dir: &File, device: u64, name: &'a CStr) -> io::Result<Option<Entry<'a>>> {
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: `name` ends in a zero byte, and fstatat fills `info` when it returns zero.
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            info.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    let mode = info.st_mode & libc::S_IFMT;
    if !matches!(mode, libc::S_IFDIR | libc::S_IFREG)
        || info.st_dev as u64 != device
        || info.st_flags & SF_FIRMLINK != 0
    {
        return Ok(None);
    }
    Ok(Some(Entry {
        name: OsStr::from_bytes(name.to_bytes()),
        dir: mode == libc::S_IFDIR,
        allocated: info.st_blocks as u64 * 512,
        size: info.st_size as u64,
        inode: info.st_ino,
        links: info.st_nlink.into(),
        created: info.st_birthtime,
        modified: info.st_mtime,
        offline: info.st_flags & SF_DATALESS != 0,
        clone: info.st_ino,
        copies: 1,
        partly: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeSet,
        fs,
        os::{macos::fs::MetadataExt as _, unix::fs::symlink},
        process::Command,
    };

    #[test]
    fn batches_match_stat_and_skip_links() -> io::Result<()> {
        let root = crate::testing::folder("bulk");
        fs::create_dir(root.join("d"))?;
        fs::write(root.join("résumé"), b"local")?;
        fs::hard_link(root.join("résumé"), root.join("link"))?;
        File::create(root.join("sparse"))?.set_len(1 << 30)?;
        symlink("d", root.join("alias"))?;
        for i in 0..24 {
            fs::write(root.join(i.to_string()), [i as u8])?;
        }

        let mut reader = Reader(vec![0; 512]);
        let mut names = BTreeSet::new();
        let failed = reader.read(&root, false, |entry| {
            let meta = root.join(entry.name).symlink_metadata().unwrap();
            assert!(names.insert(entry.name.to_owned()));
            assert_eq!(entry.dir, meta.is_dir());
            assert_eq!(entry.inode, meta.ino());
            assert_eq!(entry.modified, meta.mtime());
            assert_eq!(entry.created, meta.st_birthtime());
            assert!(!entry.offline);
            if !entry.dir {
                assert_eq!(entry.size, meta.len());
                assert_eq!(entry.allocated, meta.blocks() * 512);
                assert_eq!(u64::from(entry.links), meta.nlink());
            }
        })?;
        assert_eq!(failed, 0);
        assert_eq!(names.len(), 28);
        assert!(!names.contains(OsStr::new("alias")));
        assert!(
            reader
                .read(&root.join("alias"), true, |_| panic!())
                .is_err()
        );
        assert_eq!(reader.read(&root.join("d"), true, |_| panic!())?, 0);
        let failed = fallback(&root, &File::open(&root)?, |entry| {
            assert!(names.remove(entry.name))
        })?;
        assert_eq!(failed, 0);
        assert!(names.is_empty());
        fs::remove_dir_all(root)
    }

    #[test]
    fn knows_which_files_share_their_space() -> io::Result<()> {
        let root = crate::testing::folder("clones");
        fs::write(root.join("first"), vec![7; 50_000])?;
        for copy in ["second", "changed"] {
            let copied = Command::new("/bin/cp")
                .arg("-c")
                .args([root.join("first"), root.join(copy)])
                .status()?;
            assert!(copied.success());
        }
        fs::write(root.join("alone"), vec![8; 50_000])?;
        let changed = File::options().write(true).open(root.join("changed"))?;
        std::os::unix::fs::FileExt::write_all_at(&changed, &[9; 100], 0)?;
        changed.sync_all()?;

        let first = fs::metadata(root.join("first"))?.ino();
        let mut seen = 0;
        let mut reader = Reader::default();
        reader.read(&root, true, |entry| {
            seen += 1;
            let expected = match entry.name.to_str().unwrap() {
                "first" | "second" => (first, 2, true),
                "changed" => (entry.clone, 1, true),
                _ => (entry.inode, 1, false),
            };
            let found = (entry.clone, entry.copies, entry.partly);
            assert_eq!(found, expected, "{:?}", entry.name);
        })?;
        assert_eq!(seen, 4);
        // The scan only asks where a file comes from.
        reader.read(&root, false, |entry| assert_eq!(entry.copies, 1))?;
        fs::remove_dir_all(root)
    }
}

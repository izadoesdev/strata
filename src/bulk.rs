//! One reusable macOS directory buffer per scan worker.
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

pub struct Entry<'a> {
    pub name: &'a OsStr,
    pub dir: bool,
    pub allocated: u64,
    pub size: u64,
    pub inode: u64,
    pub links: u32,
    pub modified: i64,
    pub accessed: i64,
    pub offline: bool,
}

// sys/attr.h, sys/vnode.h and sys/stat.h values missing from libc.
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const VREG: u32 = 1;
const VDIR: u32 = 2;
const SF_FIRMLINK: u32 = 0x0080_0000;
pub(crate) const SF_DATALESS: u32 = 0x4000_0000;

const COMMON: u32 = libc::ATTR_CMN_NAME
    | libc::ATTR_CMN_OBJTYPE
    | libc::ATTR_CMN_MODTIME
    | libc::ATTR_CMN_ACCTIME
    | libc::ATTR_CMN_FLAGS
    | libc::ATTR_CMN_FILEID;
const FILE: u32 =
    libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE | libc::ATTR_FILE_DATALENGTH;

// FSOPT_PACK_INVAL_ATTRS fixes the layout, but directory and file fields are alternatives.
#[repr(C, packed(4))]
struct Record {
    length: u32,
    valid: libc::attribute_set_t,
    error: u32,
    name: libc::attrreference_t,
    kind: u32,
    modified: libc::timespec,
    accessed: libc::timespec,
    flags: u32,
    inode: u64,
    mount_or_links: u32,
}

pub struct Reader(Vec<u8>);

impl Default for Reader {
    fn default() -> Self {
        Self(vec![0; 64 * 1024])
    }
}

impl Reader {
    pub fn read(&mut self, path: &Path, mut visit: impl FnMut(Entry<'_>)) -> io::Result<u64> {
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
            forkattr: 0,
        };
        let mut failed = 0;
        let mut first = true;
        loop {
            // The descriptor, bitmap and writable buffer live through this synchronous call.
            let count = unsafe {
                libc::getattrlistbulk(
                    dir.as_raw_fd(),
                    (&raw mut attrs).cast(),
                    self.0.as_mut_ptr().cast(),
                    self.0.len(),
                    libc::FSOPT_PACK_INVAL_ATTRS.into(),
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
                match decode(record, &dir) {
                    Ok(Some(entry)) => visit(entry),
                    Ok(None) => {}
                    Err(_) => failed += 1,
                }
            }
        }
    }
}

fn decode<'a>(record: &'a [u8], dir: &File) -> io::Result<Option<Entry<'a>>> {
    let invalid = io::ErrorKind::InvalidData;
    let (header, extra) = record
        .split_first_chunk::<{ size_of::<Record>() }>()
        .ok_or(invalid)?;
    // Checked header length; Record contains only integer fields with Darwin's 4-byte packing.
    let r = unsafe { header.as_ptr().cast::<Record>().read_unaligned() };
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
    let (links, allocated, size) = match r.kind {
        VDIR if r.mount_or_links == 0 && r.flags & SF_FIRMLINK == 0 => (1, 0, 0),
        VREG => {
            let (allocated, size) = extra.split_first_chunk().ok_or(invalid)?;
            (
                r.mount_or_links,
                u64::from_ne_bytes(*allocated),
                u64::from_ne_bytes(*size.first_chunk().ok_or(invalid)?),
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(Entry {
        name: OsStr::from_bytes(name.to_bytes()),
        dir: r.kind == VDIR,
        allocated,
        size,
        links,
        inode: r.inode,
        modified: r.modified.tv_sec,
        accessed: r.accessed.tv_sec,
        offline: r.flags & SF_DATALESS != 0,
    }))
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
    // Resolve only this leaf relative to the original directory, including on fallback filesystems.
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
        modified: info.st_mtime,
        accessed: info.st_atime,
        offline: info.st_flags & SF_DATALESS != 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeSet, fs, os::unix::fs::symlink};

    #[test]
    fn batches_match_stat_and_skip_links() -> io::Result<()> {
        let root = std::env::temp_dir()
            .canonicalize()?
            .join(format!("strata-bulk-{}", std::process::id()));
        fs::create_dir(&root)?;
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
        let failed = reader.read(&root, |entry| {
            let meta = root.join(entry.name).symlink_metadata().unwrap();
            assert!(names.insert(entry.name.to_owned()));
            assert_eq!(entry.dir, meta.is_dir());
            assert_eq!(entry.inode, meta.ino());
            assert_eq!(entry.modified, meta.mtime());
            assert_eq!(entry.accessed, meta.atime());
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
        assert!(reader.read(&root.join("alias"), |_| panic!()).is_err());
        assert_eq!(reader.read(&root.join("d"), |_| panic!())?, 0);
        let failed = fallback(&root, &File::open(&root)?, |entry| {
            assert!(names.remove(entry.name))
        })?;
        assert_eq!(failed, 0);
        assert!(names.is_empty());
        fs::remove_dir_all(root)
    }
}

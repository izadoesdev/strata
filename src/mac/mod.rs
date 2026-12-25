//! The macOS calls that have no safe wrapper.
pub mod bulk;
pub mod running;
pub mod watch;

use libc::{attribute_set_t, attrlist};
use objc2_foundation::{
    NSArray, NSData, NSFileManager, NSPropertyListMutabilityOptions, NSPropertyListSerialization,
    NSString, NSURL, NSUserDefaults, ns_string,
};
use std::{
    ffi::{CStr, CString, OsString, c_int, c_void},
    fs::File,
    io,
    mem::MaybeUninit,
    os::{
        fd::AsRawFd,
        macos::fs::MetadataExt as _,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Path, PathBuf},
};

// sys/stat.h flags that libc leaves out.
const SF_RESTRICTED: u32 = 0x0008_0000;
const SF_NOUNLINK: u32 = 0x0010_0000;
const SF_FIRMLINK: u32 = 0x0080_0000;
const SF_DATALESS: u32 = 0x4000_0000;

/// Opens the item itself, never what a link in its path leads to.
pub const NO_LINKS: c_int = libc::O_NOFOLLOW_ANY;

/// Keeps this process from changing access times or downloading files kept in the cloud.
pub fn prepare() -> io::Result<()> {
    unsafe extern "C" {
        fn setiopolicy_np(kind: c_int, scope: c_int, policy: c_int) -> c_int;
    }
    const ATIME_UPDATES: c_int = 2;
    const MATERIALIZE_DATALESS_FILES: c_int = 3;
    for kind in [ATIME_UPDATES, MATERIALIZE_DATALESS_FILES] {
        // SAFETY: This sets a policy for the process and touches no memory.
        if unsafe { setiopolicy_np(kind, 0, 1) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Has the current thread give way to anything the user is doing.
pub fn background() {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, priority: c_int) -> c_int;
    }
    const UTILITY: u32 = 0x11;
    // SAFETY: Only the calling thread changes.
    unsafe { pthread_set_qos_class_self_np(UTILITY, 0) };
}

pub fn offline(file: &std::fs::Metadata) -> bool {
    file.st_flags() & SF_DATALESS != 0
}

/// Total and free bytes on the drive that holds `path`.
pub fn capacity(path: &Path) -> Option<(u64, u64)> {
    let stats = drive(path)?;
    let block = u64::from(stats.f_bsize);
    Some((stats.f_blocks * block, stats.f_bavail * block))
}

fn drive(path: &Path) -> Option<libc::statfs> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: statfs fills the struct when it returns zero.
    unsafe { (libc::statfs(path.as_ptr(), stats.as_mut_ptr()) == 0).then(|| stats.assume_init()) }
}

/// Where a file on the same drive as `root` is. When it has several names, this is any of them.
pub fn name(root: &Path, inode: u64) -> Option<PathBuf> {
    unsafe extern "C" {
        fn fsgetpath(path: *mut u8, size: usize, drive: *const libc::fsid_t, id: u64) -> isize;
    }
    let drive = drive(root)?;
    let mut path = vec![0; libc::PATH_MAX as usize];
    // SAFETY: `path` has room for `size` bytes, and both outlive the call.
    let length = unsafe { fsgetpath(path.as_mut_ptr(), path.len(), &drive.f_fsid, inode) };
    // The length includes the zero byte at the end.
    path.truncate(usize::try_from(length).ok()?.checked_sub(1)?);
    Some(OsString::from_vec(path).into())
}

/// What this volume alone uses. Capacity minus free counts every volume on the same drive.
pub fn volume_used(path: &Path) -> Option<u64> {
    let wanted = attribute_set_t {
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_SPACEUSED,
        ..NONE
    };
    ask_path::<i64>(path, wanted, 0)?.try_into().ok()
}

/// The space that deleting this file would give back. Clones share the rest.
pub fn exclusive(path: &Path) -> Option<u64> {
    let wanted = attribute_set_t {
        forkattr: libc::ATTR_CMNEXT_PRIVATESIZE,
        ..NONE
    };
    ask_path(path, wanted, libc::FSOPT_ATTR_CMN_EXTENDED)
}

pub fn volume_id(file: &File) -> Option<[u8; 16]> {
    let wanted = attribute_set_t {
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        ..NONE
    };
    ask_file(file, wanted, 0).filter(|id| *id != [0; 16])
}

/// A number that changes with every write. `None` while the file is open for writing in memory.
pub fn generation(file: &File) -> Option<u32> {
    let wanted = attribute_set_t {
        commonattr: libc::ATTR_CMN_GEN_COUNT,
        ..NONE
    };
    ask_file(file, wanted, libc::FSOPT_ATTR_CMN_EXTENDED).filter(|&n| n != 0)
}

const NONE: attribute_set_t = attribute_set_t {
    commonattr: 0,
    volattr: 0,
    dirattr: 0,
    fileattr: 0,
    forkattr: 0,
};

#[repr(C, packed(4))]
struct Reply<T> {
    length: u32,
    found: attribute_set_t,
    value: T,
}

fn ask_path<T: Copy>(path: &Path, wanted: attribute_set_t, options: u32) -> Option<T> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let options = options | libc::FSOPT_NOFOLLOW_ANY;
    // SAFETY: `ask` passes a list and a buffer of the given size that outlive the call.
    ask(wanted, |list, buffer, size| unsafe {
        libc::getattrlist(path.as_ptr(), list, buffer, size, options)
    })
}

fn ask_file<T: Copy>(file: &File, wanted: attribute_set_t, options: u32) -> Option<T> {
    // SAFETY: As above, and `file` stays open during the call.
    ask(wanted, |list, buffer, size| unsafe {
        libc::fgetattrlist(file.as_raw_fd(), list, buffer, size, options)
    })
}

/// Asks for a single attribute, and returns it if this file system has it.
fn ask<T: Copy>(
    wanted: attribute_set_t,
    call: impl FnOnce(*mut c_void, *mut c_void, usize) -> c_int,
) -> Option<T> {
    let mut list = attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: wanted.commonattr | libc::ATTR_CMN_RETURNED_ATTRS,
        volattr: wanted.volattr,
        dirattr: wanted.dirattr,
        fileattr: wanted.fileattr,
        forkattr: wanted.forkattr,
    };
    let mut reply = MaybeUninit::<Reply<T>>::zeroed();
    let failed = call(
        (&raw mut list).cast(),
        reply.as_mut_ptr().cast(),
        size_of::<Reply<T>>(),
    );
    if failed != 0 {
        return None;
    }
    // SAFETY: Every field is plain numbers, zeroed first and then filled in by the kernel.
    let reply = unsafe { reply.assume_init() };
    let found = reply.found;
    let has = |found: u32, wanted: u32| found & wanted == wanted;
    (has(found.commonattr, wanted.commonattr)
        // This bit only says that the others are for a volume.
        && has(found.volattr | libc::ATTR_VOL_INFO, wanted.volattr)
        && has(found.dirattr, wanted.dirattr)
        && has(found.forkattr, wanted.forkattr))
    .then_some(reply.value)
}

/// Moves an item to the Trash if it is still the one that was scanned. Returns where it went.
pub fn trash(path: &Path, device: u32, inode: u64) -> Result<PathBuf, String> {
    let file = File::options()
        .read(true)
        .custom_flags(NO_LINKS | libc::O_EVTONLY)
        .open(path)
        .map_err(|e| e.to_string())?;
    let found = file.metadata().map_err(|e| e.to_string())?;
    let mount = || {
        let wanted = attribute_set_t {
            dirattr: libc::ATTR_DIR_MOUNTSTATUS,
            ..NONE
        };
        ask_file::<u32>(&file, wanted, 0) != Some(0)
    };
    if found.dev() as u32 != device
        || found.ino() != inode
        || !(found.is_dir() || found.is_file())
        || found.st_flags() & (SF_NOUNLINK | SF_RESTRICTED | SF_FIRMLINK | SF_DATALESS) != 0
        || (found.is_dir() && mount())
    {
        return Err("It changed since the scan, or macOS protects it.".into());
    }
    objc2::rc::autoreleasepool(|_| {
        let url = |path: &str| {
            NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), found.is_dir())
        };
        // By its number, so that nothing that takes its place from here on is moved instead.
        // Some drives only have names.
        let item = url(&format!("/.vol/{device}/{inode}")).fileReferenceURL();
        let url = item.unwrap_or_else(|| url(&path.to_string_lossy()));
        let mut moved = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut moved))
            .map_err(|e| e.localizedDescription().to_string())?;
        Ok(moved
            .and_then(|url| url.path())
            .map(|path| path.to_string().into())
            .unwrap_or_default())
    })
}

/// Moves something, unless there is already something else with that name.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let [from, to] = [from, to].map(|path| CString::new(path.as_os_str().as_bytes()));
    let (from, to) = (from?, to?);
    // SAFETY: Both are strings that outlive the call.
    match unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// When something was put where it is, or else when it was made. An archive or a copy often sets
/// its other dates back.
pub fn added(path: &Path) -> Option<u32> {
    let wanted = attribute_set_t {
        commonattr: libc::ATTR_CMN_ADDEDTIME,
        ..NONE
    };
    let added = ask_path::<libc::timespec>(path, wanted, 0).map(|time| time.tv_sec);
    let made = || Some(path.symlink_metadata().ok()?.st_birthtime());
    added.or_else(made)?.try_into().ok()
}

/// The page that a file was downloaded from, if a browser said so. Without what comes after `?`,
/// which can have someone's key in it.
pub fn source(path: &Path) -> Option<String> {
    const NAME: &CStr = c"com.apple.metadata:kMDItemWhereFroms";
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut data = vec![0u8; 16 * 1024];
    // SAFETY: `data` has room for that many bytes, and everything outlives the call.
    let length = unsafe {
        let (data, size) = (data.as_mut_ptr().cast(), data.len());
        libc::getxattr(
            path.as_ptr(),
            NAME.as_ptr(),
            data,
            size,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    data.truncate(length.try_into().ok()?);
    let data = NSData::with_bytes(&data);
    let options = NSPropertyListMutabilityOptions(0);
    // SAFETY: Nobody needs to know the format, so that can be null.
    let list = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            options,
            std::ptr::null_mut(),
        )
    };
    let places = list.ok()?.downcast::<NSArray>().ok()?;
    let places = places
        .iter()
        .filter_map(|place| place.downcast::<NSString>().ok());
    // The file itself comes first, and then the page with the link to it.
    let places = places.map(|place| place.to_string());
    let page = places.filter(|place| place.starts_with("http")).last()?;
    Some(page.split(['?', '#']).next()?.to_owned())
}

/// Whether to look for duplicates after each scan.
pub fn auto_check() -> bool {
    !NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("DisableAutoCheck"))
}

pub fn set_auto_check(on: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(!on, ns_string!("DisableAutoCheck"));
}

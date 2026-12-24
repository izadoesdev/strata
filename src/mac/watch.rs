//! Hears from macOS which folders change, including those that changed while Strata was closed.
use crate::{engine::News, scan::Change};
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2_core_foundation::{CFArray, CFString, CFUUIDBytes};
use objc2_core_services::{
    ConstFSEventStreamRef, FSEventStreamContext, FSEventStreamCreate, FSEventStreamInvalidate,
    FSEventStreamRef, FSEventStreamRelease, FSEventStreamSetDispatchQueue, FSEventStreamStart,
    FSEventStreamStop, FSEventsCopyUUIDForDevice, FSEventsGetCurrentEventId,
    kFSEventStreamCreateFlagIgnoreSelf, kFSEventStreamCreateFlagWatchRoot,
    kFSEventStreamEventFlagEventIdsWrapped, kFSEventStreamEventFlagHistoryDone,
    kFSEventStreamEventFlagKernelDropped, kFSEventStreamEventFlagMustScanSubDirs,
    kFSEventStreamEventFlagRootChanged, kFSEventStreamEventFlagUserDropped,
};
use std::{
    ffi::{CStr, OsStr, c_char, c_void},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{NonNull, null_mut},
};

type Tell = Box<dyn Fn(News) + Send + Sync>;

/// The log started over, macOS couldn't keep up, or one of the folders was moved or replaced.
const LOST: u32 = kFSEventStreamEventFlagEventIdsWrapped
    | kFSEventStreamEventFlagKernelDropped
    | kFSEventStreamEventFlagUserDropped
    | kFSEventStreamEventFlagRootChanged;

pub struct Watcher {
    stream: FSEventStreamRef,
    queue: DispatchRetained<DispatchQueue>,
    tell: *mut Tell,
}

// SAFETY: The stream is only used again to stop it, which any thread may do.
unsafe impl Send for Watcher {}

/// The last change macOS has recorded, on any drive.
pub fn now() -> u64 {
    // SAFETY: It takes no arguments and returns a number.
    unsafe { FSEventsGetCurrentEventId() }
}

/// Identifies this drive's log. A new one means that what it recorded before is gone.
pub fn log_id(device: u32) -> Option<[u8; 16]> {
    // SAFETY: An unknown device returns nothing.
    let id = unsafe { FSEventsCopyUUIDForDevice(device as libc::dev_t) }?;
    // SAFETY: Both are sixteen bytes with nothing between them.
    Some(unsafe { std::mem::transmute::<CFUUIDBytes, [u8; 16]>(id.uuid_bytes()) })
}

impl Watcher {
    /// Reports every folder under `paths` that changed since that point in the log, then live.
    pub fn start(
        paths: &[PathBuf],
        since: u64,
        tell: impl Fn(News) + Send + Sync + 'static,
    ) -> Option<Self> {
        let paths: Vec<_> = paths
            .iter()
            .map(|path| CFString::from_str(&path.to_string_lossy()))
            .collect();
        let paths = CFArray::from_retained_objects(&paths);
        let tell: *mut Tell = Box::into_raw(Box::new(Box::new(tell)));
        let mut context = FSEventStreamContext {
            version: 0,
            info: tell.cast(),
            retain: None,
            release: None,
            copyDescription: None,
        };
        let queue = DispatchQueue::new("dev.izadoes.strata.changes", None);
        // SAFETY: `heard` matches the callback's type, the paths are strings, and `tell` lives
        // until `drop` has stopped the stream.
        unsafe {
            let stream = FSEventStreamCreate(
                None,
                Some(heard),
                &mut context,
                paths.as_opaque(),
                since,
                1.,
                kFSEventStreamCreateFlagIgnoreSelf | kFSEventStreamCreateFlagWatchRoot,
            );
            let watcher = Self {
                stream,
                queue,
                tell,
            };
            if stream.is_null() {
                return None;
            }
            FSEventStreamSetDispatchQueue(stream, Some(&watcher.queue));
            FSEventStreamStart(stream).then_some(watcher)
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: Nothing calls `heard` once the stream is invalid and its queue is empty.
        unsafe {
            if !self.stream.is_null() {
                FSEventStreamStop(self.stream);
                FSEventStreamInvalidate(self.stream);
                FSEventStreamRelease(self.stream);
                self.stream = null_mut();
            }
            self.queue.exec_sync(|| {});
            drop(Box::from_raw(self.tell));
        }
    }
}

unsafe extern "C-unwind" fn heard(
    _: ConstFSEventStreamRef,
    tell: *mut c_void,
    count: usize,
    paths: NonNull<c_void>,
    flags: NonNull<u32>,
    ids: NonNull<u64>,
) {
    // SAFETY: macOS passes back `tell`, and `count` items in each of the three arrays.
    let (tell, paths, flags, ids) = unsafe {
        (
            &*tell.cast::<Tell>(),
            std::slice::from_raw_parts(paths.cast::<*const c_char>().as_ptr(), count),
            std::slice::from_raw_parts(flags.as_ptr(), count),
            std::slice::from_raw_parts(ids.as_ptr(), count),
        )
    };
    let mut changes = Vec::with_capacity(count);
    let mut last = 0;
    let mut done = false;
    for ((&path, &flags), &id) in paths.iter().zip(flags).zip(ids) {
        if flags & LOST != 0 {
            return tell(News::Lost);
        }
        if flags & kFSEventStreamEventFlagHistoryDone != 0 {
            done = true;
            continue;
        }
        last = id;
        // SAFETY: Each path is a string that ends in a zero byte.
        let path = OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes());
        changes.push(Change {
            path: Path::new(path).components().collect(),
            deep: flags & kFSEventStreamEventFlagMustScanSubDirs != 0,
        });
    }
    if !changes.is_empty() {
        tell(News::Changed(changes, last));
    }
    if done {
        tell(News::CaughtUp);
    }
}

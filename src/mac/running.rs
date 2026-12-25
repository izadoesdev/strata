//! What is running, and which files and folders each program uses.
use std::{
    ffi::{OsStr, OsString, c_int, c_void},
    mem::MaybeUninit,
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr,
};

// sys/proc_info.h, sys/vnode.h and sys/syslimits.h values that libc leaves out.
const PROC_PIDFDVNODEPATHINFO: c_int = 2;
const VREG: c_int = 1;
const ARG_MAX: usize = 1 << 20;

/// An open file, as macOS describes it.
#[repr(C)]
struct OpenFile {
    about: [u64; 3],
    path: libc::vnode_info_path,
}

/// Calls `visit` with every program that this user may look at, and each place it runs from, works
/// in or has a file open in. This is everything that `lsof` knows, in a fraction of the time.
pub fn each(mut visit: impl FnMut(i32, &Path)) {
    let mut ids = vec![0_i32; 16_384];
    // SAFETY: The buffer is as long as it says.
    let count = unsafe { libc::proc_listallpids(ids.as_mut_ptr().cast(), size(&ids)) };
    ids.truncate(usize::try_from(count).unwrap_or(0));
    let mut files: Vec<libc::proc_fdinfo> = Vec::with_capacity(4096);
    let mut path = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    for id in ids {
        let (buffer, room) = (path.as_mut_ptr().cast(), path.len() as u32);
        // SAFETY: The buffer is as long as it says.
        let length = unsafe {
            match libc::proc_pidpath(id, buffer, room) {
                // An update can replace the file that it runs from. It still has a name then.
                0 => libc::proc_name(id, buffer, room),
                length => length,
            }
        };
        // It has ended.
        if length <= 0 {
            continue;
        }
        visit(id, Path::new(OsStr::from_bytes(&path[..length as usize])));
        if let Some(folders) = ask::<libc::proc_vnodepathinfo>(|buffer, size| {
            // SAFETY: `ask` passes a buffer of this size.
            unsafe { libc::proc_pidinfo(id, libc::PROC_PIDVNODEPATHINFO, 0, buffer, size) }
        }) {
            visit(id, path_of(&folders.pvi_cdir));
        }
        let room = (files.capacity() * size_of::<libc::proc_fdinfo>()) as c_int;
        // SAFETY: There is room for this much, and macOS says how much of it is used.
        unsafe {
            let buffer = files.as_mut_ptr().cast();
            let used = libc::proc_pidinfo(id, libc::PROC_PIDLISTFDS, 0, buffer, room);
            files.set_len(usize::try_from(used).unwrap_or(0) / size_of::<libc::proc_fdinfo>());
        }
        for file in files
            .iter()
            .filter(|file| file.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
        {
            let open = ask::<OpenFile>(|buffer, size| {
                // SAFETY: `ask` passes a buffer of this size.
                unsafe {
                    libc::proc_pidfdinfo(id, file.proc_fd, PROC_PIDFDVNODEPATHINFO, buffer, size)
                }
            });
            // Finder and editors keep folders open only to hear about changes.
            if let Some(open) = open.filter(|open| open.path.vip_vi.vi_type == VREG) {
                visit(id, path_of(&open.path));
            }
        }
    }
}

/// How a program was started. Empty when macOS won't say.
pub fn arguments(id: i32) -> Vec<OsString> {
    // macOS has the count, the file it runs from, and then each of them with a zero after it.
    let mut data = vec![0_u8; ARG_MAX];
    let mut ask = [libc::CTL_KERN, libc::KERN_PROCARGS2, id];
    let mut length = data.len();
    // SAFETY: Both buffers are as long as they say.
    let failed = unsafe {
        let (ask, room, data) = (ask.as_mut_ptr(), &raw mut length, data.as_mut_ptr().cast());
        libc::sysctl(ask, 3, data, room, ptr::null_mut(), 0)
    };
    data.truncate(if failed == 0 { length } else { 0 });
    let Some((count, rest)) = data.split_first_chunk() else {
        return vec![];
    };
    let count = usize::try_from(i32::from_ne_bytes(*count)).unwrap_or(0);
    let mut parts = rest.split(|&byte| byte == 0);
    parts.next();
    let parts = parts.skip_while(|part| part.is_empty()).take(count);
    parts
        .map(|part| OsStr::from_bytes(part).to_owned())
        .collect()
}

fn size<T>(buffer: &[T]) -> c_int {
    size_of_val(buffer) as c_int
}

/// Lets macOS fill a struct, which it does completely or not at all.
fn ask<T>(call: impl FnOnce(*mut c_void, c_int) -> c_int) -> Option<T> {
    let mut answer = MaybeUninit::<T>::zeroed();
    let size = size_of::<T>() as c_int;
    let length = call(answer.as_mut_ptr().cast(), size);
    // SAFETY: These structs are only numbers, zeroed first and then filled in by the kernel.
    (length == size).then(|| unsafe { answer.assume_init() })
}

fn path_of(info: &libc::vnode_info_path) -> &Path {
    let path = info.vip_path.as_flattened();
    // SAFETY: Characters and bytes have the same size.
    let path = unsafe { std::slice::from_raw_parts(path.as_ptr().cast::<u8>(), path.len()) };
    let length = path.iter().position(|&byte| byte == 0).unwrap_or(0);
    Path::new(OsStr::from_bytes(&path[..length]))
}

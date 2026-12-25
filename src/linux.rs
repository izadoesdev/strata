//! Stands in for macOS, so that tests and pictures of the window can be made on Linux.
use std::{
    ffi::CString,
    fs::{self, File, Metadata},
    io,
    mem::MaybeUninit,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    time::UNIX_EPOCH,
};

/// Reading doesn't change when a file was last used either, as `prepare` ensures on a Mac.
pub const NO_LINKS: libc::c_int = libc::O_NOFOLLOW | libc::O_NOATIME;

pub fn prepare() -> io::Result<()> {
    Ok(())
}

pub fn background() {}

pub fn offline(_: &Metadata) -> bool {
    false
}

pub fn capacity(path: &Path) -> Option<(u64, u64)> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: statvfs fills the struct when it returns zero.
    let stats = unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        stats.assume_init()
    };
    Some((
        stats.f_blocks * stats.f_frsize,
        stats.f_bavail * stats.f_frsize,
    ))
}

pub fn volume_used(_: &Path) -> Option<u64> {
    None
}

pub fn exclusive(_: &Path) -> Option<u64> {
    None
}

pub fn volume_id(_: &File) -> Option<[u8; 16]> {
    Some([1; 16])
}

pub fn generation(_: &File) -> Option<u32> {
    Some(1)
}

/// macOS knows where a file is by its inode. Here that takes a search.
pub fn name(root: &Path, inode: u64) -> Option<PathBuf> {
    let items = fs::read_dir(root).ok()?.flatten().map(|item| item.path());
    let mut items: Vec<_> = items.collect();
    items.sort_unstable();
    items.into_iter().find_map(|path| {
        let info = path.symlink_metadata().ok()?;
        if info.is_dir() {
            return name(&path, inode);
        }
        (info.ino() == inode).then_some(path)
    })
}

pub fn trash(path: &Path, device: u32, inode: u64) -> Result<PathBuf, String> {
    let found = path.symlink_metadata().map_err(|e| e.to_string())?;
    if found.dev() as u32 != device || found.ino() != inode {
        return Err("It changed since the scan, or macOS protects it.".into());
    }
    let trash = std::env::home_dir().ok_or("No home folder")?.join(".Trash");
    let mut to = trash.join(path.file_name().ok_or("No name")?);
    if to.exists() {
        to.as_mut_os_string().push(format!(" {inode}"));
    }
    fs::create_dir_all(trash)
        .and_then(|()| fs::rename(path, &to))
        .map_err(|e| e.to_string())?;
    Ok(to)
}

pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    if to.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

pub fn added(path: &Path) -> Option<u32> {
    let made = path.symlink_metadata().ok()?.created().ok()?;
    let time = made.duration_since(UNIX_EPOCH).ok()?;
    time.as_secs().try_into().ok()
}

pub fn source(_: &Path) -> Option<String> {
    None
}

static AUTO_CHECK: AtomicBool = AtomicBool::new(true);

pub fn auto_check() -> bool {
    AUTO_CHECK.load(Relaxed)
}

pub fn set_auto_check(on: bool) {
    AUTO_CHECK.store(on, Relaxed);
}

pub mod bulk {
    use crate::scan::Entry;
    use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

    #[derive(Default)]
    pub struct Reader(());

    impl Reader {
        pub fn read(
            &mut self,
            path: &Path,
            _: bool,
            mut visit: impl FnMut(Entry<'_>),
        ) -> io::Result<u64> {
            let device = path.symlink_metadata()?.dev();
            let mut failed = 0;
            for item in fs::read_dir(path)? {
                let item = item?;
                let Ok(info) = item.metadata() else {
                    failed += 1;
                    continue;
                };
                if (info.is_dir() || info.is_file()) && info.dev() == device {
                    visit(Entry {
                        name: &item.file_name(),
                        dir: info.is_dir(),
                        allocated: info.blocks() * 512,
                        size: info.len(),
                        inode: info.ino(),
                        links: if info.is_dir() {
                            1
                        } else {
                            info.nlink() as u32
                        },
                        created: super::added(&item.path()).unwrap_or(0).into(),
                        modified: info.mtime(),
                        offline: false,
                        clone: info.ino(),
                        copies: 1,
                        partly: false,
                    });
                }
            }
            Ok(failed)
        }
    }
}

pub mod running {
    use std::{
        ffi::{OsStr, OsString},
        fs,
        os::unix::ffi::OsStrExt,
        path::Path,
    };

    pub fn arguments(id: i32) -> Vec<OsString> {
        let line = fs::read(format!("/proc/{id}/cmdline")).unwrap_or_default();
        let parts = line.split_inclusive(|&byte| byte == 0);
        let parts = parts.map(|part| part.strip_suffix(b"\0").unwrap_or(part));
        parts
            .map(|part| OsStr::from_bytes(part).to_owned())
            .collect()
    }

    pub fn each(mut visit: impl FnMut(i32, &Path)) {
        let programs = fs::read_dir("/proc").into_iter().flatten().flatten();
        for program in programs {
            let Some(id) = program
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            let place = |of: &str| fs::read_link(program.path().join(of));
            // One that is about to end doesn't run from anywhere any more.
            let Ok(file) = place("exe") else {
                continue;
            };
            visit(id, &file);
            if let Ok(folder) = place("cwd") {
                visit(id, &folder);
            }
        }
    }
}

pub mod watch {
    use crate::engine::News;
    use std::path::PathBuf;

    pub struct Watcher;

    impl Watcher {
        pub fn start(_: &[PathBuf], _: u64, _: impl Fn(News) + Send + Sync) -> Option<Self> {
            None
        }
    }

    pub fn now() -> u64 {
        0
    }

    pub fn log_id(_: u32) -> Option<[u8; 16]> {
        None
    }
}

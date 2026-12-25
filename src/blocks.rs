//! Where memory comes from. macOS keeps large blocks after they are freed, and counts them as
//! used. Every update frees an index that nothing needs again, so large blocks come straight from
//! the system here, and go straight back.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    ptr,
};

const LARGE: usize = 1024 * 1024;

pub struct Blocks;

/// Whether a block is made of whole pages. Those start at a multiple of at least this much.
fn large(layout: Layout) -> bool {
    layout.size() >= LARGE && layout.align() <= 4096
}

/// New pages, which are empty.
fn pages(size: usize) -> *mut u8 {
    let access = libc::PROT_READ | libc::PROT_WRITE;
    let new = libc::MAP_PRIVATE | libc::MAP_ANON;
    // SAFETY: This asks for memory that nothing else uses.
    let pages = unsafe { libc::mmap(ptr::null_mut(), size, access, new, -1, 0) };
    if pages == libc::MAP_FAILED {
        return ptr::null_mut();
    }
    pages.cast()
}

// SAFETY: The layout alone decides where a block comes from, so each goes back to the same place.
// For the rest, whoever calls these has promised what the system asks for.
unsafe impl GlobalAlloc for Blocks {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if large(layout) {
            return pages(layout.size());
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if large(layout) {
            return pages(layout.size());
        }
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if large(layout) {
            unsafe { libc::munmap(block.cast(), layout.size()) };
        } else {
            unsafe { System.dealloc(block, layout) };
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        if !large(layout) && !large(new) {
            return unsafe { System.realloc(block, layout, size) };
        }
        unsafe {
            let moved = self.alloc(new);
            if !moved.is_null() {
                ptr::copy_nonoverlapping(block, moved, layout.size().min(size));
                self.dealloc(block, layout);
            }
            moved
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_keep_what_is_in_them_when_their_size_changes() {
        let mut numbers: Vec<u32> = vec![];
        for n in 0..1_000_000 {
            numbers.push(n);
        }
        assert!(numbers.iter().copied().eq(0..1_000_000));
        numbers.truncate(10);
        numbers.shrink_to_fit();
        assert_eq!(numbers, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        numbers.resize(LARGE, 7);
        assert_eq!((numbers[9], numbers[10], numbers[LARGE - 1]), (9, 7, 7));
        assert!(vec![0_u8; 3 * LARGE].iter().all(|&byte| byte == 0));
    }

    /// Megabytes that macOS counts as used by this process.
    #[cfg(target_os = "macos")]
    fn used() -> u64 {
        // SAFETY: Numbers can be zero, and the call fills in what it is told this is.
        let info = unsafe {
            let mut info: libc::rusage_info_v4 = std::mem::zeroed();
            let into = (&raw mut info).cast();
            let done = libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, into);
            assert_eq!(done, 0);
            info
        };
        info.ri_phys_footprint / 1_000_000
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn freed_blocks_dont_count_as_used() {
        let before = used();
        for n in 1..=20 {
            drop(std::hint::black_box(vec![1_u8; 50_000_000 + n * LARGE]));
        }
        assert!(used() < before + 500, "{} after {before}", used());
    }
}

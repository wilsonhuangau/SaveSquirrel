//! Host-test shim: links the real core (rlib) and routes its heap through the C harness's capped allocator
//! (the Switch build uses libc malloc as the global allocator, host::Malloc in core/src/host.rs).
use std::alloc::{GlobalAlloc, Layout};
use std::ffi::c_void;

extern "C" {
    fn ht_malloc(n: usize) -> *mut c_void;
    fn ht_realloc(p: *mut c_void, n: usize) -> *mut c_void;
    fn ht_free(p: *mut c_void);
    fn ht_posix_memalign(out: *mut *mut c_void, align: usize, n: usize) -> i32;
}

struct Capped;

unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.align() <= 16 {
            ht_malloc(l.size().max(1)) as *mut u8
        } else {
            let mut p: *mut c_void = std::ptr::null_mut();
            if ht_posix_memalign(&mut p, l.align(), l.size().max(1)) != 0 { std::ptr::null_mut() } else { p as *mut u8 }
        }
    }
    unsafe fn dealloc(&self, p: *mut u8, _l: Layout) {
        ht_free(p as *mut c_void)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
        if l.align() <= 16 {
            ht_realloc(p as *mut c_void, new_size.max(1)) as *mut u8
        } else {
            let np = self.alloc(Layout::from_size_align_unchecked(new_size, l.align()));
            if !np.is_null() {
                std::ptr::copy_nonoverlapping(p, np, l.size().min(new_size));
                self.dealloc(p, l);
            }
            np
        }
    }
}

#[global_allocator]
static A: Capped = Capped;

// keep the core's C ABI symbols alive in the staticlib
pub use savesync_core::*;

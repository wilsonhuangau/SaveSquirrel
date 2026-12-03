//! SaveSquirrel core: JKSV zips, content hashing, the sync API client and the decision engine,
//! behind a small JSON C ABI (`include/savesync_core.h`).
//!
//! On the Switch (`target_os = "horizon"`) the crate is `no_std` + `alloc` and everything the OS
//! provides (files, sockets, clock, log) comes from `host/host.c` through the host ABI. On the
//! desktop it is a normal std crate (tests, CLI) using the very same host.c.
#![cfg_attr(target_os = "horizon", no_std)]

extern crate alloc;

pub mod cmd;
pub mod config;
pub mod decision;
pub mod engine;
pub mod ffi;
pub mod hash;
pub mod host;
pub mod http;
pub mod meta;
pub mod play;
pub mod state;
pub mod util;
pub mod zip;

#[cfg(test)]
mod tests;

#[cfg(target_os = "horizon")]
#[global_allocator]
static ALLOC: host::Malloc = host::Malloc;

#[cfg(target_os = "horizon")]
#[panic_handler]
fn panic(info: &::core::panic::PanicInfo) -> ! {
    host::log(host::Level::Error, &alloc::format!("savesync-core panic: {info}"));
    unsafe { host::abort() }
}

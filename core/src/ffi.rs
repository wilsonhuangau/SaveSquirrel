//! The C ABI (`include/savesync_core.h`). All calls return a heap JSON string freed with `ss_free`.

#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::engine::Core;
use crate::host;
use alloc::boxed::Box;
use alloc::ffi::CString;
use alloc::string::{String, ToString};
use core::ffi::{c_char, c_int, c_void, CStr};
use serde_json::{json, Value};

pub type CommitCb = Option<extern "C" fn(*mut c_void) -> c_int>;

fn arg(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

fn out(v: Value) -> *mut c_char {
    CString::new(v.to_string().replace('\0', "")).unwrap_or_default().into_raw()
}

fn with<F: FnOnce(&mut Core) -> Value>(h: *mut Core, f: F) -> *mut c_char {
    if h.is_null() {
        return out(json!({"ok": false, "result": "error", "error": "null handle"}));
    }
    out(f(unsafe { &mut *h }))
}

#[no_mangle]
pub extern "C" fn ss_open(work_dir: *const c_char, config_path: *const c_char) -> *mut Core {
    match Core::open(&arg(work_dir), &arg(config_path)) {
        Ok(c) => Box::into_raw(Box::new(c)),
        Err(e) => {
            host::warn(&alloc::format!("ss_open failed: {e}"));
            core::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "C" fn ss_register(h: *mut Core, users_json: *const c_char) -> *mut c_char {
    let u = arg(users_json);
    with(h, |c| c.register(&u))
}

#[no_mangle]
pub extern "C" fn ss_refresh(h: *mut Core) -> *mut c_char {
    with(h, |c| c.refresh())
}

#[no_mangle]
pub extern "C" fn ss_check_launch(h: *mut Core, save_json: *const c_char) -> *mut c_char {
    let s = arg(save_json);
    with(h, |c| c.check_launch(&s))
}

#[no_mangle]
pub extern "C" fn ss_check_exit(h: *mut Core, save_json: *const c_char) -> *mut c_char {
    let s = arg(save_json);
    with(h, |c| c.check_exit(&s))
}

#[no_mangle]
pub extern "C" fn ss_apply_update(h: *mut Core, save_json: *const c_char, commit: CommitCb, ctx: *mut c_void) -> *mut c_char {
    let s = arg(save_json);
    with(h, |c| {
        let mut cb = || match commit {
            Some(f) => f(ctx) != 0,
            None => true,
        };
        c.apply_update(&s, &mut cb)
    })
}

#[no_mangle]
pub extern "C" fn ss_upload(h: *mut Core, save_json: *const c_char, meta_b64: *const c_char, force: c_int) -> *mut c_char {
    let (s, m) = (arg(save_json), arg(meta_b64));
    with(h, |c| c.upload(&s, &m, force != 0))
}

#[no_mangle]
pub extern "C" fn ss_scan(h: *mut Core, save_json: *const c_char, commit_id: u64) -> *mut c_char {
    let s = arg(save_json);
    with(h, |c| c.scan(&s, commit_id))
}

#[no_mangle]
pub extern "C" fn ss_needs_scan(h: *mut Core, uid: *const c_char, title: *const c_char, commit_id: u64) -> c_int {
    if h.is_null() {
        return 1;
    }
    let c = unsafe { &*h };
    c.needs_scan(&arg(uid), &arg(title), commit_id) as c_int
}

#[no_mangle]
pub extern "C" fn ss_prefetch(h: *mut Core) -> *mut c_char {
    with(h, |c| c.prefetch())
}

#[no_mangle]
pub extern "C" fn ss_set_policy(h: *mut Core, uid: *const c_char, title: *const c_char, down: *const c_char, up: *const c_char) -> c_int {
    if h.is_null() {
        return 0;
    }
    let c = unsafe { &mut *h };
    c.set_policy(&arg(uid), &arg(title), &arg(down), &arg(up)) as c_int
}

#[no_mangle]
pub extern "C" fn ss_command(h: *mut Core, line: *const c_char) -> *mut c_char {
    let l = arg(line);
    with(h, |c| c.command(&l))
}

/// The console's lifetime play statistics (pdm), JSON array; uploaded when changed.
#[no_mangle]
pub extern "C" fn ss_play_totals(h: *mut Core, totals_json: *const c_char) -> *mut c_char {
    let j = arg(totals_json);
    with(h, |c| c.play_totals(&j))
}

#[no_mangle]
pub extern "C" fn ss_status(h: *mut Core) -> *mut c_char {
    with(h, |c| c.status())
}

#[no_mangle]
pub extern "C" fn ss_free(s: *mut c_char) {
    if !s.is_null() {
        drop(unsafe { CString::from_raw(s) });
    }
}

#[no_mangle]
pub extern "C" fn ss_close(h: *mut Core) {
    if !h.is_null() {
        drop(unsafe { Box::from_raw(h) });
    }
}

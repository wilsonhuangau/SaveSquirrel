//! Safe wrapper over the core's C ABI, so the CLI (and the selftest) exercise exactly what the
//! Switch sysmodule calls.

use savesync_core::engine::Core;
use savesync_core::ffi::*;
use serde_json::Value;
use std::ffi::{c_char, c_int, c_void, CStr, CString};

pub enum Commit {
    /// Every commit succeeds.
    Ok,
    /// The n-th commit call (1-based) fails once.
    FailOnce(u32),
    /// Every commit fails (also while restoring the backup).
    Sticky,
}

struct Ctx {
    calls: u32,
    mode: Commit,
}

extern "C" fn commit_cb(ctx: *mut c_void) -> c_int {
    let c = unsafe { &mut *(ctx as *mut Ctx) };
    c.calls += 1;
    match c.mode {
        Commit::Ok => 1,
        Commit::FailOnce(n) => (c.calls != n) as c_int,
        Commit::Sticky => 0,
    }
}

pub struct Abi {
    h: *mut Core,
}

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(p: *mut c_char) -> Value {
    assert!(!p.is_null());
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    ss_free(p);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("core returned bad json ({e}): {s}"))
}

impl Abi {
    pub fn open(work: &str, config: &str) -> Option<Abi> {
        let h = ss_open(cs(work).as_ptr(), cs(config).as_ptr());
        if h.is_null() {
            None
        } else {
            Some(Abi { h })
        }
    }
    pub fn register(&self, users: &str) -> Value {
        take(ss_register(self.h, cs(users).as_ptr()))
    }
    pub fn refresh(&self) -> Value {
        take(ss_refresh(self.h))
    }
    pub fn check_launch(&self, save: &str) -> Value {
        take(ss_check_launch(self.h, cs(save).as_ptr()))
    }
    pub fn check_exit(&self, save: &str) -> Value {
        take(ss_check_exit(self.h, cs(save).as_ptr()))
    }
    pub fn apply_update(&self, save: &str, mode: Commit) -> Value {
        let mut ctx = Ctx { calls: 0, mode };
        take(ss_apply_update(self.h, cs(save).as_ptr(), Some(commit_cb), &mut ctx as *mut Ctx as *mut c_void))
    }
    pub fn upload(&self, save: &str, meta_b64: &str, force: bool) -> Value {
        take(ss_upload(self.h, cs(save).as_ptr(), cs(meta_b64).as_ptr(), force as c_int))
    }
    pub fn scan(&self, save: &str, commit_id: u64) -> Value {
        take(ss_scan(self.h, cs(save).as_ptr(), commit_id))
    }
    pub fn needs_scan(&self, uid: &str, title: &str, commit_id: u64) -> bool {
        ss_needs_scan(self.h, cs(uid).as_ptr(), cs(title).as_ptr(), commit_id) == 1
    }
    pub fn prefetch(&self) -> Value {
        take(ss_prefetch(self.h))
    }
    pub fn set_policy(&self, uid: &str, title: &str, down: &str, up: &str) -> bool {
        ss_set_policy(self.h, cs(uid).as_ptr(), cs(title).as_ptr(), cs(down).as_ptr(), cs(up).as_ptr()) == 1
    }
    pub fn command(&self, line: &str) -> Value {
        take(ss_command(self.h, cs(line).as_ptr()))
    }
    pub fn play_totals(&self, j: &str) -> Value {
        take(ss_play_totals(self.h, cs(j).as_ptr()))
    }
    pub fn status(&self) -> Value {
        take(ss_status(self.h))
    }
}

impl Drop for Abi {
    fn drop(&mut self) {
        ss_close(self.h);
    }
}

//! The host ABI (`host/host.h`) and safe wrappers over it.
#![allow(dead_code)]

use alloc::ffi::CString;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_void};

extern "C" {
    fn ssh_open(path: *const c_char, mode: c_int) -> c_int;
    fn ssh_read(fd: c_int, buf: *mut c_void, n: usize) -> i64;
    fn ssh_write(fd: c_int, buf: *const c_void, n: usize) -> i64;
    fn ssh_seek(fd: c_int, off: i64, whence: c_int) -> i64;
    fn ssh_fsync(fd: c_int) -> c_int;
    fn ssh_close(fd: c_int) -> c_int;
    fn ssh_stat(path: *const c_char, size: *mut i64, is_dir: *mut c_int, mtime: *mut i64) -> c_int;
    fn ssh_list_dir(
        path: *const c_char,
        cb: extern "C" fn(*mut c_void, *const c_char, c_int, i64),
        ctx: *mut c_void,
    ) -> c_int;
    fn ssh_mkdir(path: *const c_char) -> c_int;
    fn ssh_remove(path: *const c_char) -> c_int;
    fn ssh_rmdir(path: *const c_char) -> c_int;
    fn ssh_rename(from: *const c_char, to: *const c_char) -> c_int;
    fn ssh_tcp_connect(host: *const c_char, port: c_int, timeout_ms: c_int) -> c_int;
    fn ssh_send(fd: c_int, buf: *const c_void, n: usize, timeout_ms: c_int) -> i64;
    fn ssh_recv(fd: c_int, buf: *mut c_void, n: usize, timeout_ms: c_int) -> i64;
    fn ssh_sock_close(fd: c_int);
    fn ssh_tls_open(fd: c_int, host: *const c_char, timeout_ms: c_int) -> c_int;
    fn ssh_tls_send(h: c_int, buf: *const c_void, n: usize, timeout_ms: c_int) -> i64;
    fn ssh_tls_recv(h: c_int, buf: *mut c_void, n: usize, timeout_ms: c_int) -> i64;
    fn ssh_tls_close(h: c_int);
    fn ssh_unix_time() -> i64;
    fn ssh_monotonic_ms() -> u64;
    fn ssh_log(level: c_int, line: *const c_char);
    fn ssh_set_log_file(path: *const c_char);
    #[cfg(target_os = "horizon")]
    fn ssh_aligned_alloc(align: usize, size: usize) -> *mut c_void;
}

pub const TIMEOUT: i64 = -2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoError(pub String);

impl core::fmt::Display for IoError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

pub type IoResult<T> = Result<T, IoError>;

fn ioerr<T>(what: &str, path: &str) -> IoResult<T> {
    Err(IoError(alloc::format!("{what} {path}")))
}

fn cstr(s: &str) -> CString {
    // Interior NULs cannot occur in validated names; strip them defensively.
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

// ---- files -------------------------------------------------------------------------------

pub struct File {
    fd: c_int,
}

impl File {
    pub fn open_read(path: &str) -> IoResult<File> {
        let c = cstr(path);
        let fd = unsafe { ssh_open(c.as_ptr(), 0) };
        if fd < 0 {
            return ioerr("cannot open", path);
        }
        Ok(File { fd })
    }
    pub fn create(path: &str) -> IoResult<File> {
        let c = cstr(path);
        let fd = unsafe { ssh_open(c.as_ptr(), 1) };
        if fd < 0 {
            return ioerr("cannot create", path);
        }
        Ok(File { fd })
    }
    pub fn append(path: &str) -> IoResult<File> {
        let c = cstr(path);
        let fd = unsafe { ssh_open(c.as_ptr(), 2) };
        if fd < 0 {
            return ioerr("cannot append", path);
        }
        Ok(File { fd })
    }
    pub fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        let r = unsafe { ssh_read(self.fd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
        if r < 0 {
            return Err(IoError("read failed".to_string()));
        }
        Ok(r as usize)
    }
    /// Read until `buf` is full or EOF; returns the number of bytes read.
    pub fn read_full(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        let mut got = 0;
        while got < buf.len() {
            let n = self.read(&mut buf[got..])?;
            if n == 0 {
                break;
            }
            got += n;
        }
        Ok(got)
    }
    pub fn write_all(&mut self, buf: &[u8]) -> IoResult<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let r = unsafe { ssh_write(self.fd, buf.as_ptr() as *const c_void, buf.len()) };
        if r < 0 || r as usize != buf.len() {
            return Err(IoError("write failed".to_string()));
        }
        Ok(())
    }
    pub fn seek(&mut self, off: u64) -> IoResult<()> {
        let r = unsafe { ssh_seek(self.fd, off as i64, 0) };
        if r < 0 {
            return Err(IoError("seek failed".to_string()));
        }
        Ok(())
    }
    pub fn pos(&mut self) -> IoResult<u64> {
        let r = unsafe { ssh_seek(self.fd, 0, 1) };
        if r < 0 {
            return Err(IoError("seek failed".to_string()));
        }
        Ok(r as u64)
    }
    pub fn size(&mut self) -> IoResult<u64> {
        let cur = self.pos()?;
        let r = unsafe { ssh_seek(self.fd, 0, 2) };
        if r < 0 {
            return Err(IoError("seek failed".to_string()));
        }
        self.seek(cur)?;
        Ok(r as u64)
    }
    pub fn read_at(&mut self, off: u64, buf: &mut [u8]) -> IoResult<()> {
        self.seek(off)?;
        if self.read_full(buf)? != buf.len() {
            return Err(IoError("short read".to_string()));
        }
        Ok(())
    }
    pub fn sync(&mut self) {
        unsafe {
            ssh_fsync(self.fd);
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe {
            ssh_close(self.fd);
        }
    }
}

// ---- paths & directories -----------------------------------------------------------------

pub fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    if a.ends_with('/') {
        alloc::format!("{a}{b}")
    } else {
        alloc::format!("{a}/{b}")
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Stat {
    pub size: u64,
    pub is_dir: bool,
    pub mtime: i64,
}

pub fn stat(path: &str) -> Option<Stat> {
    let c = cstr(path);
    let (mut size, mut is_dir, mut mtime) = (0i64, 0 as c_int, 0i64);
    let r = unsafe { ssh_stat(c.as_ptr(), &mut size, &mut is_dir, &mut mtime) };
    if r != 0 {
        return None;
    }
    Some(Stat { size: size.max(0) as u64, is_dir: is_dir != 0, mtime })
}

pub fn exists(path: &str) -> bool {
    stat(path).is_some()
}

pub fn is_dir(path: &str) -> bool {
    stat(path).map(|s| s.is_dir).unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

extern "C" fn list_cb(ctx: *mut c_void, name: *const c_char, is_dir: c_int, size: i64) {
    let v = unsafe { &mut *(ctx as *mut Vec<DirEntry>) };
    let n = unsafe { core::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned();
    v.push(DirEntry { name: n, is_dir: is_dir != 0, size: size.max(0) as u64 });
}

/// Directory entries sorted by name (byte order).
pub fn list_dir(path: &str) -> IoResult<Vec<DirEntry>> {
    let c = cstr(path);
    let mut v: Vec<DirEntry> = Vec::new();
    let r = unsafe { ssh_list_dir(c.as_ptr(), list_cb, &mut v as *mut _ as *mut c_void) };
    if r != 0 {
        return ioerr("cannot list", path);
    }
    v.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    Ok(v)
}

pub fn mkdir(path: &str) -> IoResult<()> {
    let c = cstr(path);
    if unsafe { ssh_mkdir(c.as_ptr()) } != 0 {
        return ioerr("cannot mkdir", path);
    }
    Ok(())
}

pub fn mkdir_p(path: &str) -> IoResult<()> {
    let mut cur = String::new();
    for (i, part) in path.split('/').enumerate() {
        if i > 0 {
            cur.push('/');
        }
        cur.push_str(part);
        if part.is_empty() || part == "." || (i == 0 && part.ends_with(':')) {
            continue;
        }
        if !is_dir(&cur) {
            mkdir(&cur)?;
        }
    }
    Ok(())
}

pub fn remove_file(path: &str) -> IoResult<()> {
    let c = cstr(path);
    if unsafe { ssh_remove(c.as_ptr()) } != 0 {
        return ioerr("cannot remove", path);
    }
    Ok(())
}

pub fn rmdir(path: &str) -> IoResult<()> {
    let c = cstr(path);
    if unsafe { ssh_rmdir(c.as_ptr()) } != 0 {
        return ioerr("cannot rmdir", path);
    }
    Ok(())
}

/// Remove a file or a whole directory tree. Missing path is fine.
pub fn remove_tree(path: &str) -> IoResult<()> {
    match stat(path) {
        None => Ok(()),
        Some(s) if !s.is_dir => remove_file(path),
        Some(_) => {
            for e in list_dir(path)? {
                remove_tree(&join(path, &e.name))?;
            }
            rmdir(path)
        }
    }
}

/// Remove everything inside a directory but keep the directory itself.
pub fn clear_dir(path: &str) -> IoResult<()> {
    for e in list_dir(path)? {
        remove_tree(&join(path, &e.name))?;
    }
    Ok(())
}

pub fn rename(from: &str, to: &str) -> IoResult<()> {
    let (a, b) = (cstr(from), cstr(to));
    if unsafe { ssh_rename(a.as_ptr(), b.as_ptr()) } != 0 {
        return ioerr("cannot rename", from);
    }
    Ok(())
}

pub fn read_file(path: &str) -> IoResult<Vec<u8>> {
    let mut f = File::open_read(path)?;
    let mut out = Vec::new();
    let mut buf = alloc::vec![0u8; 16 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

pub fn read_string(path: &str) -> IoResult<String> {
    String::from_utf8(read_file(path)?).map_err(|_| IoError(alloc::format!("not utf-8: {path}")))
}

/// Atomic write: tmp file next to the target, fsync, rename.
pub fn write_file_atomic(path: &str, data: &[u8]) -> IoResult<()> {
    let tmp = alloc::format!("{path}.tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync();
    }
    if let Err(e) = rename(&tmp, path) {
        let _ = remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

pub fn write_file(path: &str, data: &[u8]) -> IoResult<()> {
    let mut f = File::create(path)?;
    f.write_all(data)
}

/// Directory part of a path ("a/b/c" -> "a/b"), or "" when there is none.
pub fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[..i],
        None => "",
    }
}

// ---- sockets -----------------------------------------------------------------------------

/// Time allowed for the TLS handshake (certificate chain + key exchange on a Switch CPU).
const TLS_HANDSHAKE_MS: u32 = 20_000;

pub struct Socket {
    fd: c_int,
    /// TLS session handle, or -1 for plain TCP.
    tls: c_int,
}

impl Socket {
    /// Plain TCP, or TCP + TLS (system certificate store, host name and dates verified) when `tls`.
    pub fn connect(host: &str, port: u16, timeout_ms: u32, tls: bool) -> IoResult<Socket> {
        let h = cstr(host);
        let fd = unsafe { ssh_tcp_connect(h.as_ptr(), port as c_int, timeout_ms as c_int) };
        if fd < 0 {
            return Err(IoError(alloc::format!("cannot connect to {host}:{port}")));
        }
        if !tls {
            return Ok(Socket { fd, tls: -1 });
        }
        let t = unsafe { ssh_tls_open(fd, h.as_ptr(), TLS_HANDSHAKE_MS as c_int) };
        if t < 0 {
            unsafe { ssh_sock_close(fd) };
            return Err(IoError(alloc::format!("TLS handshake with {host} failed")));
        }
        Ok(Socket { fd, tls: t })
    }
    pub fn send_all(&mut self, buf: &[u8], timeout_ms: u32) -> IoResult<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let r = unsafe {
            if self.tls >= 0 {
                ssh_tls_send(self.tls, buf.as_ptr() as *const c_void, buf.len(), timeout_ms as c_int)
            } else {
                ssh_send(self.fd, buf.as_ptr() as *const c_void, buf.len(), timeout_ms as c_int)
            }
        };
        if r == TIMEOUT {
            return Err(IoError("send timeout".to_string()));
        }
        if r < 0 {
            return Err(IoError("send failed".to_string()));
        }
        Ok(())
    }
    /// Ok(0) = EOF.
    pub fn recv(&mut self, buf: &mut [u8], timeout_ms: u32) -> IoResult<usize> {
        let r = unsafe {
            if self.tls >= 0 {
                ssh_tls_recv(self.tls, buf.as_mut_ptr() as *mut c_void, buf.len(), timeout_ms as c_int)
            } else {
                ssh_recv(self.fd, buf.as_mut_ptr() as *mut c_void, buf.len(), timeout_ms as c_int)
            }
        };
        if r == TIMEOUT {
            return Err(IoError("receive timeout".to_string()));
        }
        if r < 0 {
            return Err(IoError("receive failed".to_string()));
        }
        Ok(r as usize)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        unsafe {
            if self.tls >= 0 {
                ssh_tls_close(self.tls);
            }
            ssh_sock_close(self.fd)
        }
    }
}

// ---- misc --------------------------------------------------------------------------------

pub fn unix_time() -> i64 {
    unsafe { ssh_unix_time() }
}

pub fn monotonic_ms() -> u64 {
    unsafe { ssh_monotonic_ms() }
}

#[derive(Clone, Copy)]
pub enum Level {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
}

pub fn log(level: Level, msg: &str) {
    let c = cstr(msg);
    unsafe { ssh_log(level as c_int, c.as_ptr()) }
}

/// Log to `path` (rotated to `path.old` above 256 KiB).
pub fn set_log_file(path: &str) {
    if stat(path).map(|s| s.size > 256 * 1024).unwrap_or(false) {
        let _ = rename(path, &alloc::format!("{path}.old"));
    }
    let c = cstr(path);
    unsafe { ssh_set_log_file(c.as_ptr()) }
}

pub fn info(msg: &str) {
    log(Level::Info, msg)
}
pub fn warn(msg: &str) {
    log(Level::Warn, msg)
}

// ---- allocator / abort (Switch build only) -----------------------------------------------

#[cfg(target_os = "horizon")]
pub struct Malloc;

#[cfg(target_os = "horizon")]
extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn realloc(p: *mut c_void, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    pub fn abort() -> !;
}

#[cfg(target_os = "horizon")]
unsafe impl core::alloc::GlobalAlloc for Malloc {
    unsafe fn alloc(&self, l: core::alloc::Layout) -> *mut u8 {
        if l.align() <= 16 {
            malloc(l.size().max(1)) as *mut u8
        } else {
            ssh_aligned_alloc(l.align(), l.size().max(1)) as *mut u8
        }
    }
    unsafe fn dealloc(&self, p: *mut u8, _l: core::alloc::Layout) {
        free(p as *mut c_void)
    }
    unsafe fn realloc(&self, p: *mut u8, l: core::alloc::Layout, new_size: usize) -> *mut u8 {
        if l.align() <= 16 {
            realloc(p as *mut c_void, new_size.max(1)) as *mut u8
        } else {
            let np = self.alloc(core::alloc::Layout::from_size_align_unchecked(new_size, l.align()));
            if !np.is_null() {
                core::ptr::copy_nonoverlapping(p, np, l.size().min(new_size));
                self.dealloc(p, l);
            }
            np
        }
    }
}

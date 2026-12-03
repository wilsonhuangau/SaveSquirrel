//! SHA-256 helpers and the content hash (DESIGN section 2).
//!
//! content = sha256 over the entries sorted by path (byte order), each as
//! `"D <path>\n"` (directory) or `"F <path> <size> <sha256hex>\n"` (file), `.nx_save_meta.bin`
//! excluded, directories implied by file paths included.

use crate::host;
use crate::meta::META_NAME;
use crate::util::{hex, Error, Result};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

pub fn sha256_file(path: &str) -> Result<String> {
    let mut f = host::File::open_read(path)?;
    let mut h = Sha256::new();
    let mut buf = alloc::vec![0u8; 32 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

enum Node {
    Dir,
    File(u64, String),
}

#[derive(Default)]
pub struct ContentHasher {
    nodes: BTreeMap<String, Node>,
}

impl ContentHasher {
    pub fn new() -> Self {
        Self::default()
    }

    fn add_parents(&mut self, path: &str) {
        let mut end = 0;
        while let Some(i) = path[end..].find('/') {
            end += i;
            self.nodes.entry(path[..end].into()).or_insert(Node::Dir);
            end += 1;
        }
    }

    pub fn add_dir(&mut self, path: &str) {
        let p = path.trim_end_matches('/');
        if p.is_empty() {
            return;
        }
        self.add_parents(p);
        self.nodes.entry(p.into()).or_insert(Node::Dir);
    }

    pub fn add_file(&mut self, path: &str, size: u64, sha_hex: String) {
        self.add_parents(path);
        self.nodes.insert(path.into(), Node::File(size, sha_hex));
    }

    pub fn finish(self) -> String {
        let mut h = Sha256::new();
        for (p, n) in &self.nodes {
            match n {
                Node::Dir => h.update(format!("D {p}\n").as_bytes()),
                Node::File(size, sha) => h.update(format!("F {p} {size} {sha}\n").as_bytes()),
            }
        }
        hex(&h.finalize())
    }
}

/// One entry of a save folder.
#[derive(Debug, Clone)]
pub struct FsEntry {
    pub path: String, // relative, '/' separated
    pub is_dir: bool,
    pub size: u64,
}

/// All entries below `root` (meta file at the root excluded), sorted by relative path bytes.
pub fn walk_dir(root: &str) -> Result<Vec<FsEntry>> {
    fn rec(abs: &str, rel: &str, out: &mut Vec<FsEntry>) -> Result<()> {
        for e in host::list_dir(abs)? {
            if rel.is_empty() && e.name == META_NAME {
                continue;
            }
            let r = if rel.is_empty() { e.name.clone() } else { format!("{rel}/{}", e.name) };
            if e.is_dir {
                out.push(FsEntry { path: r.clone(), is_dir: true, size: 0 });
                rec(&host::join(abs, &e.name), &r, out)?;
            } else {
                out.push(FsEntry { path: r, is_dir: false, size: e.size });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    rec(root, "", &mut out)?;
    out.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    Ok(out)
}

pub fn hash_dir(root: &str) -> Result<String> {
    if !host::is_dir(root) {
        return Err(Error::Io(format!("save folder missing: {root}")));
    }
    let mut ch = ContentHasher::new();
    for e in walk_dir(root)? {
        if e.is_dir {
            ch.add_dir(&e.path);
        } else {
            let sha = sha256_file(&host::join(root, &e.path))?;
            ch.add_file(&e.path, e.size, sha);
        }
    }
    Ok(ch.finish())
}

/// Content hash of an empty save.
pub fn empty_content() -> String {
    ContentHasher::new().finish()
}

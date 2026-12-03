//! JKSV zip handling: the packed `.nx_save_meta.bin`, entry-name safety, zip validation and the
//! content hash of DESIGN section 2.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const META_NAME: &str = ".nx_save_meta.bin";
pub const META_LEN: usize = 86;
pub const META_MAGIC: u32 = 0x56534B4A; // "JKSV" little endian

/// JKSV `fs::SaveMetaData`, packed, little endian, 86 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveMeta {
    pub revision: u8,
    pub application_id: u64,
    pub account_id: [u8; 16],
    pub system_save_id: u64,
    pub save_data_type: u8,
    pub save_data_rank: u8,
    pub save_data_index: u16,
    pub owner_id: u64,
    pub timestamp: u64,
    pub flags: u32,
    pub save_data_size: u64,
    pub journal_size: u64,
    pub commit_id: u64,
    pub save_data_space_id: u8,
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

impl SaveMeta {
    /// Parses the first 86 bytes; `None` when too short or the magic is wrong.
    pub fn parse(b: &[u8]) -> Option<SaveMeta> {
        if b.len() < META_LEN || u32::from_le_bytes(b[0..4].try_into().unwrap()) != META_MAGIC {
            return None;
        }
        Some(SaveMeta {
            revision: b[4],
            application_id: u64_at(b, 5),
            account_id: b[13..29].try_into().unwrap(),
            system_save_id: u64_at(b, 29),
            save_data_type: b[37],
            save_data_rank: b[38],
            save_data_index: u16::from_le_bytes(b[39..41].try_into().unwrap()),
            owner_id: u64_at(b, 41),
            timestamp: u64_at(b, 49),
            flags: u32::from_le_bytes(b[57..61].try_into().unwrap()),
            save_data_size: u64_at(b, 61),
            journal_size: u64_at(b, 69),
            commit_id: u64_at(b, 77),
            save_data_space_id: b[85],
        })
    }

    pub fn encode(&self) -> [u8; META_LEN] {
        let mut b = [0u8; META_LEN];
        b[0..4].copy_from_slice(&META_MAGIC.to_le_bytes());
        b[4] = self.revision;
        b[5..13].copy_from_slice(&self.application_id.to_le_bytes());
        b[13..29].copy_from_slice(&self.account_id);
        b[29..37].copy_from_slice(&self.system_save_id.to_le_bytes());
        b[37] = self.save_data_type;
        b[38] = self.save_data_rank;
        b[39..41].copy_from_slice(&self.save_data_index.to_le_bytes());
        b[41..49].copy_from_slice(&self.owner_id.to_le_bytes());
        b[49..57].copy_from_slice(&self.timestamp.to_le_bytes());
        b[57..61].copy_from_slice(&self.flags.to_le_bytes());
        b[61..69].copy_from_slice(&self.save_data_size.to_le_bytes());
        b[69..77].copy_from_slice(&self.journal_size.to_le_bytes());
        b[77..85].copy_from_slice(&self.commit_id.to_le_bytes());
        b[85] = self.save_data_space_id;
        b
    }

    /// Title id as 16 lowercase hex digits.
    pub fn title_hex(&self) -> String {
        format!("{:016x}", self.application_id)
    }

    /// Account uid as 32 lowercase hex digits (the 16 raw bytes, in stored order).
    pub fn uid_hex(&self) -> String {
        hex(&self.account_id)
    }
}

pub fn hex(b: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        let _ = write!(s, "{x:02x}");
    }
    s
}

#[derive(Debug, PartialEq, Eq)]
pub enum ArchiveError {
    NotZip,
    NoMeta,
    BadMeta,
    UnsafeName(String),
    Duplicate(String),
    Conflict(String),
    TooBig,
    Corrupt(String),
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArchiveError::NotZip => write!(f, "body is not a valid zip"),
            ArchiveError::NoMeta => write!(f, "zip has no {META_NAME}"),
            ArchiveError::BadMeta => write!(f, "{META_NAME} is not a valid JKSV save meta"),
            ArchiveError::UnsafeName(n) => write!(f, "unsafe entry name {n:?}"),
            ArchiveError::Duplicate(n) => write!(f, "duplicate entry {n:?}"),
            ArchiveError::Conflict(n) => write!(f, "entry {n:?} is both a file and a directory"),
            ArchiveError::TooBig => write!(f, "zip contents too large"),
            ArchiveError::Corrupt(m) => write!(f, "corrupt zip: {m}"),
        }
    }
}

/// Validates a zip entry name and returns it normalised (no trailing slash).
/// Rejects absolute paths, `..`, `.`, empty components, `\`, `:` and control characters.
pub fn safe_entry_name(name: &str) -> Option<String> {
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    if trimmed.is_empty() {
        return None;
    }
    for comp in trimmed.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return None;
        }
        if comp.chars().any(|c| c == '\\' || c == ':' || c.is_control()) {
            return None;
        }
    }
    Some(trimmed.to_string())
}

#[derive(Debug)]
pub struct Inspected {
    pub meta: SaveMeta,
    pub content: String,
}

enum Ent {
    Dir,
    File(u64, String),
}

/// Content hash from a sorted entry table: `D <path>\n` for directories and
/// `F <path> <size> <sha256hex>\n` for files, ordered by path.
pub fn content_hash(entries: &BTreeMap<String, Option<(u64, String)>>) -> String {
    let mut h = Sha256::new();
    for (p, e) in entries {
        match e {
            None => h.update(format!("D {p}\n")),
            Some((size, sha)) => h.update(format!("F {p} {size} {sha}\n")),
        }
    }
    hex(&h.finalize())
}

/// Validates a zip on disk: structure, CRCs, entry names, a valid `.nx_save_meta.bin`, and
/// computes the content hash. `max_uncompressed` caps the total expanded size.
pub fn inspect_zip(path: &Path, max_uncompressed: u64) -> Result<Inspected, ArchiveError> {
    let f = File::open(path).map_err(|e| ArchiveError::Corrupt(e.to_string()))?;
    let mut za = zip::ZipArchive::new(f).map_err(|_| ArchiveError::NotZip)?;
    let mut table: BTreeMap<String, Ent> = BTreeMap::new();
    let mut meta: Option<SaveMeta> = None;
    let mut total: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];

    for i in 0..za.len() {
        let mut ent = za.by_index(i).map_err(|e| ArchiveError::Corrupt(e.to_string()))?;
        let raw = ent.name().map_err(|e| ArchiveError::Corrupt(e.to_string()))?.to_string();
        let name = safe_entry_name(&raw).ok_or_else(|| ArchiveError::UnsafeName(raw.clone()))?;
        let is_dir = ent.is_dir() || raw.ends_with('/');
        if table.contains_key(&name) {
            if is_dir && matches!(table.get(&name), Some(Ent::Dir)) {
                continue; // an explicit dir entry repeated, or implied before: harmless
            }
            return Err(ArchiveError::Duplicate(name));
        }
        // implied parent directories
        let mut parent = String::new();
        let comps: Vec<&str> = name.split('/').collect();
        for c in &comps[..comps.len() - 1] {
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(c);
            match table.get(&parent) {
                Some(Ent::File(..)) => return Err(ArchiveError::Conflict(parent)),
                Some(Ent::Dir) => {}
                None => {
                    table.insert(parent.clone(), Ent::Dir);
                }
            }
        }
        if is_dir {
            table.insert(name, Ent::Dir);
            continue;
        }
        if name == META_NAME {
            let mut b = Vec::new();
            ent.by_ref()
                .take(4096)
                .read_to_end(&mut b)
                .map_err(|e| ArchiveError::Corrupt(e.to_string()))?;
            meta = Some(SaveMeta::parse(&b).ok_or(ArchiveError::BadMeta)?);
            continue;
        }
        let mut h = Sha256::new();
        let mut n: u64 = 0;
        loop {
            let k = ent.read(&mut buf).map_err(|e| ArchiveError::Corrupt(e.to_string()))?;
            if k == 0 {
                break;
            }
            n += k as u64;
            total += k as u64;
            if total > max_uncompressed {
                return Err(ArchiveError::TooBig);
            }
            h.update(&buf[..k]);
        }
        if n != ent.size() {
            return Err(ArchiveError::Corrupt(format!("size mismatch in {name}")));
        }
        if matches!(table.get(&name), Some(Ent::Dir)) {
            return Err(ArchiveError::Conflict(name));
        }
        table.insert(name, Ent::File(n, hex(&h.finalize())));
    }
    // a file entry may collide with a directory implied *later*
    let meta = meta.ok_or(ArchiveError::NoMeta)?;
    let table: BTreeMap<String, Option<(u64, String)>> = table
        .into_iter()
        .map(|(k, v)| match v {
            Ent::Dir => (k, None),
            Ent::File(n, s) => (k, Some((n, s))),
        })
        .collect();
    Ok(Inspected { meta, content: content_hash(&table) })
}

/// Files of a zip as `path -> (size, sha256)`, without directories and the meta file. Used by
/// the revision diff. Same name rules as [`inspect_zip`].
pub fn file_digests(path: &Path, max_uncompressed: u64) -> Result<BTreeMap<String, (u64, String)>, ArchiveError> {
    let f = File::open(path).map_err(|e| ArchiveError::Corrupt(e.to_string()))?;
    let mut za = zip::ZipArchive::new(f).map_err(|_| ArchiveError::NotZip)?;
    let mut out = BTreeMap::new();
    let mut total = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    for i in 0..za.len() {
        let mut ent = za.by_index(i).map_err(|e| ArchiveError::Corrupt(e.to_string()))?;
        let raw = ent.name().map_err(|e| ArchiveError::Corrupt(e.to_string()))?.to_string();
        let name = safe_entry_name(&raw).ok_or_else(|| ArchiveError::UnsafeName(raw.clone()))?;
        if ent.is_dir() || raw.ends_with('/') || name == META_NAME {
            continue;
        }
        let mut h = Sha256::new();
        let mut n = 0u64;
        loop {
            let k = ent.read(&mut buf).map_err(|e| ArchiveError::Corrupt(e.to_string()))?;
            if k == 0 {
                break;
            }
            n += k as u64;
            total += k as u64;
            if total > max_uncompressed {
                return Err(ArchiveError::TooBig);
            }
            h.update(&buf[..k]);
        }
        out.insert(name, (n, hex(&h.finalize())));
    }
    Ok(out)
}

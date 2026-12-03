//! `save.dmsync` codec (DESIGN section 8.2): decode and validate a NX2Apple save file, turn it
//! into the deterministic JKSV zip of section 2, and encode a revision zip back into a
//! `save.dmsync`.
//!
//! Layout (little endian): a 144 byte header (`"DMSYNC1\n"`, u32 version = 1, u32 entry count,
//! 32 ASCII hex = first 16 bytes of the SHA-256 below, i64 saved, `char title[24]`,
//! `char device[64]`), the entries (24 byte header, path, guest name, contents) and the end
//! marker `"DMSYNCE\n"`. The hash covers, per entry in file order, the first 16 header bytes,
//! the path, the guest name and the contents.

use crate::archive::{META_LEN, META_NAME, SaveMeta, content_hash, hex, safe_entry_name};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read, Seek, Write};
use std::ops::Range;
use std::path::Path;

pub const MAGIC: &[u8; 8] = b"DMSYNC1\n";
pub const END: &[u8; 8] = b"DMSYNCE\n";
pub const HEADER_LEN: usize = 144;
pub const ENTRY_LEN: usize = 24;
/// Entry cap of section 8.2.
pub const MAX_ENTRIES: u32 = 20_000;
/// The device name written by [`encode_zip`].
/// Kept as the pre-rename name: it is a wire value stored in existing saves (NX2Apple round trip).
pub const DEVICE: &str = "SaveSyncNX";
/// Room allowed for headers and paths on top of the content cap when reading from a reader.
const OVERHEAD_SLACK: u64 = 16 << 20;

#[derive(Debug, PartialEq, Eq)]
pub enum DmsyncError {
    /// The file is damaged or violates the format (HTTP 400).
    Invalid(String),
    /// Contents exceed the size cap (HTTP 413, or 400 where a single code is wanted).
    TooLarge,
    /// A valid file with no file under `save/` (HTTP 422).
    NoAccountSave,
    /// Reading or writing failed.
    Io(String),
}

impl std::fmt::Display for DmsyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DmsyncError::Invalid(m) => write!(f, "invalid save.dmsync: {m}"),
            DmsyncError::TooLarge => write!(f, "save.dmsync contents too large"),
            DmsyncError::NoAccountSave => write!(f, "save.dmsync holds no account save (save/)"),
            DmsyncError::Io(m) => write!(f, "i/o error: {m}"),
        }
    }
}
impl std::error::Error for DmsyncError {}

fn bad<T>(m: impl Into<String>) -> Result<T, DmsyncError> {
    Err(DmsyncError::Invalid(m.into()))
}
fn io(e: impl std::fmt::Display) -> DmsyncError {
    DmsyncError::Io(e.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    /// `save/`: the account save.
    Save,
    /// `save_device/`: dropped.
    Device,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub version: u32,
    pub saved: i64,
    /// 16 uppercase hex digits.
    pub title: String,
    pub device: String,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub kind: Kind,
    pub area: Area,
    /// Full path as stored, e.g. `save/a/b.dat`.
    pub path: String,
    pub guest: String,
    pub size: u64,
    pub mtime: i64,
    range: Range<usize>,
}

/// A fully validated `save.dmsync`. Contents stay inside the one input buffer.
#[derive(Debug)]
pub struct Dmsync {
    pub header: Header,
    pub entries: Vec<Entry>,
    /// The 32 hex characters of the header, `None` when the save has no file.
    pub hash: Option<String>,
    buf: Vec<u8>,
}

impl Dmsync {
    pub fn contents(&self, e: &Entry) -> &[u8] {
        &self.buf[e.range.clone()]
    }
    /// Number of `save_device/` entries that [`to_zip`](Self::to_zip) drops.
    pub fn device_entries(&self) -> usize {
        self.entries.iter().filter(|e| e.area == Area::Device).count()
    }
    pub fn title_id(&self) -> u64 {
        u64::from_str_radix(&self.header.title, 16).unwrap_or(0)
    }
}

fn component_ok(c: &str) -> bool {
    !(c.is_empty() || c == "." || c == ".." || c.contains('\0'))
}

fn hash_hex(h: Sha256) -> String {
    hex(&h.finalize()[..16])
}

/// Reads and validates. `max_bytes` caps the summed size of all file contents (and, with the
/// slack for headers, the input).
pub fn decode_reader<R: Read>(r: R, max_bytes: u64) -> Result<Dmsync, DmsyncError> {
    let limit = max_bytes.saturating_add(OVERHEAD_SLACK);
    let mut buf = Vec::new();
    r.take(limit + 1).read_to_end(&mut buf).map_err(io)?;
    if buf.len() as u64 > limit {
        return Err(DmsyncError::TooLarge);
    }
    decode(buf, max_bytes)
}

/// Validates `buf` completely (section 8.2) or rejects it whole. No copy of the contents is made.
pub fn decode(buf: Vec<u8>, max_bytes: u64) -> Result<Dmsync, DmsyncError> {
    if buf.len() < HEADER_LEN + END.len() || &buf[0..8] != MAGIC {
        return bad("bad magic or too short");
    }
    let u32_at = |o: usize| u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
    let version = u32_at(8);
    if version != 1 {
        return bad(format!("unsupported version {version}"));
    }
    let count = u32_at(12);
    if count > MAX_ENTRIES {
        return bad(format!("too many entries ({count})"));
    }
    let want: Option<String> = {
        let f = &buf[16..48];
        if f.iter().all(|&b| b == 0) {
            None
        } else if f.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Some(String::from_utf8(f.to_vec()).unwrap())
        } else {
            return bad("malformed hash field");
        }
    };
    let saved = i64::from_le_bytes(buf[48..56].try_into().unwrap());
    let nul = |b: &[u8]| b.iter().position(|&c| c == 0).unwrap_or(b.len());
    let t = &buf[56..80];
    let title = std::str::from_utf8(&t[..nul(t)]).map_err(|_| DmsyncError::Invalid("title".into()))?;
    if title.len() != 16 || !title.bytes().all(|b| b.is_ascii_hexdigit()) {
        return bad("title is not 16 hex digits");
    }
    let d = &buf[80..144];
    let device = String::from_utf8_lossy(&d[..nul(d)]).into_owned();

    let mut sha = Sha256::new();
    let mut entries = Vec::with_capacity(count as usize);
    let mut paths: HashSet<String> = HashSet::with_capacity(count as usize);
    let mut o = HEADER_LEN;
    let mut total: u64 = 0;
    let mut any_file = false;
    let mut save_file = false;
    for i in 0..count {
        let h = buf.get(o..o + ENTRY_LEN).ok_or_else(|| DmsyncError::Invalid(format!("truncated at entry {i}")))?;
        let (ty, pad1) = (h[0], h[1]);
        let pl = u16::from_le_bytes([h[2], h[3]]) as usize;
        let gl = u16::from_le_bytes([h[4], h[5]]) as usize;
        let pad2 = u16::from_le_bytes([h[6], h[7]]);
        let size = u64::from_le_bytes(h[8..16].try_into().unwrap());
        let mtime = i64::from_le_bytes(h[16..24].try_into().unwrap());
        let kind = match ty {
            1 => Kind::Folder,
            2 => Kind::File,
            _ => return bad(format!("entry {i}: bad type {ty}")),
        };
        if pad1 != 0 || pad2 != 0 {
            return bad(format!("entry {i}: reserved bytes set"));
        }
        if kind == Kind::Folder && size != 0 {
            return bad(format!("entry {i}: folder with size"));
        }
        if pl == 0 {
            return bad(format!("entry {i}: empty path"));
        }
        let hdr16 = &h[..16];
        o += ENTRY_LEN;
        let path_b = buf.get(o..o + pl).ok_or_else(|| DmsyncError::Invalid(format!("truncated path at entry {i}")))?;
        o += pl;
        let guest_b = buf.get(o..o + gl).ok_or_else(|| DmsyncError::Invalid(format!("truncated guest at entry {i}")))?;
        o += gl;
        let path = std::str::from_utf8(path_b).map_err(|_| DmsyncError::Invalid(format!("entry {i}: path is not UTF-8")))?;
        let guest = std::str::from_utf8(guest_b).map_err(|_| DmsyncError::Invalid(format!("entry {i}: guest is not UTF-8")))?;
        let (area, rest) = if let Some(r) = path.strip_prefix("save/") {
            (Area::Save, r)
        } else if let Some(r) = path.strip_prefix("save_device/") {
            (Area::Device, r)
        } else {
            return bad(format!("entry {i}: path outside save/ and save_device/"));
        };
        if !rest.split('/').all(component_ok) {
            return bad(format!("entry {i}: unsafe path"));
        }
        if !guest.is_empty() && !(component_ok(guest) && !guest.contains('/')) {
            return bad(format!("entry {i}: unsafe guest name"));
        }
        if !paths.insert(path.to_string()) {
            return bad(format!("entry {i}: duplicate path"));
        }
        total = total.checked_add(size).ok_or(DmsyncError::TooLarge)?;
        if total > max_bytes {
            return Err(DmsyncError::TooLarge);
        }
        let end = o.checked_add(usize::try_from(size).map_err(|_| DmsyncError::TooLarge)?).ok_or(DmsyncError::TooLarge)?;
        if end > buf.len() {
            return bad(format!("truncated contents at entry {i}"));
        }
        sha.update(hdr16);
        sha.update(path_b);
        sha.update(guest_b);
        sha.update(&buf[o..end]);
        if kind == Kind::File {
            any_file = true;
            save_file |= area == Area::Save;
        }
        entries.push(Entry {
            kind,
            area,
            path: path.to_string(),
            guest: guest.to_string(),
            size,
            mtime,
            range: o..end,
        });
        o = end;
    }
    if buf.get(o..o + 8) != Some(&END[..]) {
        return bad("missing end marker");
    }
    if o + 8 != buf.len() {
        return bad("data after the end marker");
    }
    let got = if any_file { Some(hash_hex(sha)) } else { None };
    if got != want {
        return bad("hash mismatch");
    }
    if !save_file {
        return Err(DmsyncError::NoAccountSave);
    }
    Ok(Dmsync {
        header: Header { version, saved, title: title.to_ascii_uppercase(), device },
        entries,
        hash: got,
        buf,
    })
}

/// What the server needs after [`Dmsync::to_zip_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipInfo {
    /// Content hash of section 2.
    pub content: String,
    /// sha256 (hex) of the zip file.
    pub zip_sha: String,
    pub size: u64,
}

/// A fresh JKSV v1 meta: applicationID = title, account save type, uid 0, sizes 0.
pub fn fresh_meta(title: u64) -> [u8; META_LEN] {
    SaveMeta {
        revision: 1,
        application_id: title,
        account_id: [0; 16],
        system_save_id: 0,
        save_data_type: 1,
        save_data_rank: 0,
        save_data_index: 0,
        owner_id: 0,
        timestamp: 0,
        flags: 0,
        save_data_size: 0,
        journal_size: 0,
        commit_id: 0,
        save_data_space_id: 1,
    }
    .encode()
}

enum Node {
    Dir,
    File(usize),
}

impl Dmsync {
    /// Final zip tree of the `save/` entries: guest names applied to every component
    /// (a folder's guest name also renames what it holds), `save/` stripped, implied folders added.
    fn tree(&self) -> Result<BTreeMap<String, Node>, DmsyncError> {
        let mut folder_guest: HashMap<&str, &str> = HashMap::new();
        for e in &self.entries {
            if e.area == Area::Save && e.kind == Kind::Folder && !e.guest.is_empty() {
                folder_guest.insert(&e.path["save/".len()..], &e.guest);
            }
        }
        let mut t: BTreeMap<String, Node> = BTreeMap::new();
        for (idx, e) in self.entries.iter().enumerate() {
            if e.area != Area::Save {
                continue;
            }
            let host = &e.path["save/".len()..];
            let comps: Vec<&str> = host.split('/').collect();
            let mut fin = String::new();
            let mut pre = String::new();
            for (i, c) in comps.iter().enumerate() {
                if i > 0 {
                    pre.push('/');
                }
                pre.push_str(c);
                let last = i + 1 == comps.len();
                let name = if last && !e.guest.is_empty() {
                    e.guest.as_str()
                } else {
                    folder_guest.get(pre.as_str()).copied().unwrap_or(c)
                };
                if !fin.is_empty() {
                    fin.push('/');
                }
                fin.push_str(name);
                if !last {
                    match t.get(&fin) {
                        Some(Node::File(_)) => return bad(format!("file and folder share the name {fin:?}")),
                        Some(Node::Dir) => {}
                        None => {
                            t.insert(fin.clone(), Node::Dir);
                        }
                    }
                }
            }
            if safe_entry_name(&fin).as_deref() != Some(fin.as_str()) {
                return bad(format!("path {fin:?} cannot be stored in a JKSV zip"));
            }
            if fin == META_NAME {
                return bad("a file named like the JKSV meta");
            }
            match (e.kind, t.get(&fin)) {
                (Kind::Folder, Some(Node::File(_))) | (Kind::File, Some(_)) => {
                    return bad(format!("duplicate or conflicting name {fin:?}"));
                }
                (Kind::Folder, _) => {
                    t.insert(fin, Node::Dir);
                }
                (Kind::File, None) => {
                    t.insert(fin, Node::File(idx));
                }
            }
        }
        Ok(t)
    }

    /// Writes the deterministic JKSV zip of section 2 to `w` and returns the content hash.
    /// `meta` is the 86 byte `.nx_save_meta.bin` to embed; `None` makes a fresh one.
    /// `save_device/` entries are dropped (and logged).
    pub fn to_zip<W: Write + Seek>(&self, w: W, meta: Option<&[u8]>) -> Result<String, DmsyncError> {
        use zip::write::SimpleFileOptions;
        let meta_bytes: Vec<u8> = match meta {
            Some(m) => {
                if SaveMeta::parse(m).is_none() || m.len() != META_LEN {
                    return bad("meta is not a valid JKSV save meta");
                }
                m.to_vec()
            }
            None => fresh_meta(self.title_id()).to_vec(),
        };
        let dropped = self.device_entries();
        if dropped > 0 {
            tracing::info!(dropped, title = %self.header.title, "dropping save_device entries");
        }
        let tree = self.tree()?;
        let when = zip::DateTime::from_date_and_time(2020, 1, 1, 0, 0, 0).map_err(io)?;
        let opt = |m| SimpleFileOptions::default().compression_method(m).last_modified_time(when);
        let fopt = opt(zip::CompressionMethod::Deflated).unix_permissions(0o644);
        let dopt = opt(zip::CompressionMethod::Stored).unix_permissions(0o755);
        let mut zw = zip::ZipWriter::new(w);
        let mut table: BTreeMap<String, Option<(u64, String)>> = BTreeMap::new();
        zw.start_file(META_NAME, fopt).map_err(io)?;
        zw.write_all(&meta_bytes).map_err(io)?;
        for (name, node) in &tree {
            match node {
                Node::Dir => {
                    zw.add_directory(name.as_str(), dopt).map_err(io)?;
                    table.insert(name.clone(), None);
                }
                Node::File(i) => {
                    let e = &self.entries[*i];
                    let data = self.contents(e);
                    zw.start_file(name.as_str(), fopt).map_err(io)?;
                    zw.write_all(data).map_err(io)?;
                    table.insert(name.clone(), Some((e.size, hex(&Sha256::digest(data)))));
                }
            }
        }
        zw.finish().map_err(io)?;
        Ok(content_hash(&table))
    }

    /// [`to_zip`](Self::to_zip) into the file `path`, plus the zip's sha256.
    pub fn to_zip_file(&self, path: &Path, meta: Option<&[u8]>) -> Result<ZipInfo, DmsyncError> {
        let f = std::fs::File::create(path).map_err(io)?;
        let content = self.to_zip(std::io::BufWriter::new(f), meta)?;
        let mut f = std::fs::File::open(path).map_err(io)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut size = 0u64;
        loop {
            let k = f.read(&mut buf).map_err(io)?;
            if k == 0 {
                break;
            }
            size += k as u64;
            h.update(&buf[..k]);
        }
        Ok(ZipInfo { content, zip_sha: hex(&h.finalize()), size })
    }

    /// [`to_zip`](Self::to_zip) into memory: `(zip bytes, content hash)`.
    pub fn to_zip_vec(&self, meta: Option<&[u8]>) -> Result<(Vec<u8>, String), DmsyncError> {
        let mut c = Cursor::new(Vec::new());
        let content = self.to_zip(&mut c, meta)?;
        Ok((c.into_inner(), content))
    }
}

/// Entry plan of a zip, in dmsync order (depth first, folder before contents, byte order).
struct Plan {
    /// path components below `save/`, is file, zip index, size
    items: Vec<(String, Option<(usize, u64)>)>,
}

fn plan_zip<R: Read + Seek>(za: &mut zip::ZipArchive<R>) -> Result<Plan, DmsyncError> {
    let mut t: BTreeMap<Vec<String>, Option<(usize, u64)>> = BTreeMap::new();
    for i in 0..za.len() {
        let ent = za.by_index(i).map_err(io)?;
        let raw = ent.name().map_err(io)?.to_string();
        let name = safe_entry_name(&raw).ok_or_else(|| DmsyncError::Invalid(format!("unsafe zip entry {raw:?}")))?;
        let is_dir = ent.is_dir() || raw.ends_with('/');
        if !is_dir && name == META_NAME {
            continue;
        }
        let comps: Vec<&str> = name.split('/').collect();
        if comps.contains(&".DS_Store") {
            continue;
        }
        for k in 1..comps.len() {
            let key: Vec<String> = comps[..k].iter().map(|s| s.to_string()).collect();
            if let Some(Some(_)) = t.get(&key) {
                return bad("file and folder share a name");
            }
            t.entry(key).or_insert(None);
        }
        let key: Vec<String> = comps.iter().map(|s| s.to_string()).collect();
        if is_dir {
            if let Some(Some(_)) = t.get(&key) {
                return bad("file and folder share a name");
            }
            t.entry(key).or_insert(None);
        } else {
            if t.contains_key(&key) {
                return bad("duplicate or conflicting zip entry");
            }
            t.insert(key, Some((i, ent.size())));
        }
    }
    let items = t.into_iter().map(|(k, v)| (format!("save/{}", k.join("/")), v)).collect();
    Ok(Plan { items })
}

fn header16(file: bool, pl: u16, size: u64) -> [u8; 16] {
    let mut h = [0u8; 16];
    h[0] = if file { 2 } else { 1 };
    h[2..4].copy_from_slice(&pl.to_le_bytes());
    h[8..16].copy_from_slice(&size.to_le_bytes());
    h
}

fn read_exact_entry<R: Read + Seek>(
    za: &mut zip::ZipArchive<R>,
    idx: usize,
    size: u64,
    mut sink: impl FnMut(&[u8]) -> Result<(), DmsyncError>,
) -> Result<(), DmsyncError> {
    let mut ent = za.by_index(idx).map_err(io)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut n = 0u64;
    loop {
        let k = ent.read(&mut buf).map_err(io)?;
        if k == 0 {
            break;
        }
        n += k as u64;
        sink(&buf[..k])?;
    }
    if n != size {
        return bad("zip entry size mismatch");
    }
    Ok(())
}

/// Encodes a revision zip as a `save.dmsync` (section 8.2): explicit folders (implied ones
/// synthesised), `save/` prefix, empty guest names, every mtime and `saved` = `saved_at`.
/// The zip is read twice (the header hash comes first), so nothing is buffered.
pub fn encode_zip<W: Write>(zip_path: &Path, title: u64, saved_at: i64, mut out: W) -> Result<(), DmsyncError> {
    let f = std::fs::File::open(zip_path).map_err(io)?;
    let mut za = zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(io)?;
    let plan = plan_zip(&mut za)?;
    if plan.items.len() > u32::MAX as usize {
        return bad("too many entries");
    }
    let mut sha = Sha256::new();
    let mut files = 0usize;
    for (path, node) in &plan.items {
        if path.len() > u16::MAX as usize {
            return bad("path too long");
        }
        let size = node.map(|n| n.1).unwrap_or(0);
        sha.update(header16(node.is_some(), path.len() as u16, size));
        sha.update(path.as_bytes());
        if let Some((idx, size)) = *node {
            files += 1;
            read_exact_entry(&mut za, idx, size, |b| {
                sha.update(b);
                Ok(())
            })?;
        }
    }
    let mut head = Vec::with_capacity(HEADER_LEN);
    head.extend_from_slice(MAGIC);
    head.extend_from_slice(&1u32.to_le_bytes());
    head.extend_from_slice(&(plan.items.len() as u32).to_le_bytes());
    if files == 0 {
        head.extend_from_slice(&[0u8; 32]);
    } else {
        head.extend_from_slice(hash_hex(sha).as_bytes());
    }
    head.extend_from_slice(&saved_at.to_le_bytes());
    let mut t = [0u8; 24];
    let tid = format!("{title:016X}");
    t[..16].copy_from_slice(tid.as_bytes());
    head.extend_from_slice(&t);
    let mut d = [0u8; 64];
    d[..DEVICE.len()].copy_from_slice(DEVICE.as_bytes());
    head.extend_from_slice(&d);
    debug_assert_eq!(head.len(), HEADER_LEN);
    out.write_all(&head).map_err(io)?;
    for (path, node) in &plan.items {
        let size = node.map(|n| n.1).unwrap_or(0);
        let mut h = [0u8; ENTRY_LEN];
        h[..16].copy_from_slice(&header16(node.is_some(), path.len() as u16, size));
        h[16..].copy_from_slice(&saved_at.to_le_bytes());
        out.write_all(&h).map_err(io)?;
        out.write_all(path.as_bytes()).map_err(io)?;
        if let Some((idx, size)) = *node {
            read_exact_entry(&mut za, idx, size, |b| out.write_all(b).map_err(io))?;
        }
    }
    out.write_all(END).map_err(io)?;
    out.flush().map_err(io)
}

/// [`encode_zip`] into a file.
pub fn encode_zip_file(zip_path: &Path, title: u64, saved_at: i64, dest: &Path) -> Result<(), DmsyncError> {
    let f = std::fs::File::create(dest).map_err(io)?;
    encode_zip(zip_path, title, saved_at, std::io::BufWriter::new(f))
}

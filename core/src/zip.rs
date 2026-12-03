//! JKSV-compatible zip writer (deterministic) and reader (stored + deflate, CRC check, name
//! validation, size cap, extraction with a commit callback).

use crate::hash::{self, ContentHasher};
use crate::host::{self, File};
use crate::meta::{META_LEN, META_NAME};
use crate::util::{bad, Error, Result};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use miniz_oxide::deflate::core::{
    compress, create_comp_flags_from_zip_params, CompressorOxide, TDEFLFlush, TDEFLStatus,
};
use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};
use miniz_oxide::inflate::TINFLStatus;
use sha2::{Digest, Sha256};

/// 2020-01-01 00:00:00 in DOS format.
const DOS_TIME: u16 = 0;
const DOS_DATE: u16 = ((2020 - 1980) << 9) | (1 << 5) | 1;

pub const DEFAULT_MAX_TOTAL: u64 = 1 << 30;
const MAX_ENTRIES: usize = 20_000;

fn le16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn le32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

// ---- writer ------------------------------------------------------------------------------

struct CdEntry {
    name: String,
    method: u16,
    crc: u32,
    csize: u32,
    usize_: u32,
    offset: u32,
    is_dir: bool,
}

pub struct ZipWriter {
    f: File,
    entries: Vec<CdEntry>,
    pos: u64,
    comp: Option<alloc::boxed::Box<CompressorOxide>>,
    content: ContentHasher,
}

#[derive(Debug, Clone)]
pub struct ZipInfo {
    pub zip_sha: String,
    pub content: String,
    pub size: u64,
}

impl ZipWriter {
    pub fn create(path: &str) -> Result<ZipWriter> {
        Ok(ZipWriter { f: File::create(path)?, entries: Vec::new(), pos: 0, comp: None, content: ContentHasher::new() })
    }

    fn local_header(&mut self, name: &str, method: u16, crc: u32, csize: u32, usize_: u32) -> Result<()> {
        let mut h = Vec::with_capacity(30 + name.len());
        le32(&mut h, 0x0403_4b50);
        le16(&mut h, if method == 8 { 20 } else { 10 });
        le16(&mut h, 0x0800);
        le16(&mut h, method);
        le16(&mut h, DOS_TIME);
        le16(&mut h, DOS_DATE);
        le32(&mut h, crc);
        le32(&mut h, csize);
        le32(&mut h, usize_);
        le16(&mut h, name.len() as u16);
        le16(&mut h, 0);
        h.extend_from_slice(name.as_bytes());
        self.f.write_all(&h)?;
        self.pos += h.len() as u64;
        Ok(())
    }

    pub fn add_dir(&mut self, name: &str) -> Result<()> {
        let n = format!("{}/", name.trim_end_matches('/'));
        let offset = self.pos as u32;
        self.local_header(&n, 0, 0, 0, 0)?;
        self.entries.push(CdEntry { name: n, method: 0, crc: 0, csize: 0, usize_: 0, offset, is_dir: true });
        Ok(())
    }

    /// Add a file by streaming it from `src`. `track` = include it in the content hash.
    pub fn add_file_from(&mut self, name: &str, src: &str, track: bool) -> Result<()> {
        let mut input = File::open_read(src)?;
        self.add_stream(name, &mut input, track)
    }

    pub fn add_bytes(&mut self, name: &str, data: &[u8], track: bool) -> Result<()> {
        let tmp_len = data.len();
        let offset = self.entry_start(name)?;
        self.f.write_all(data)?;
        self.pos += tmp_len as u64;
        let crc = crc32fast::hash(data);
        if track {
            self.content.add_file(name, tmp_len as u64, hash::sha256_hex(data));
        }
        self.patch(offset, name, 0, crc, tmp_len as u32, tmp_len as u32)
    }

    fn entry_start(&mut self, name: &str) -> Result<u32> {
        if self.pos > 0xFFFF_0000 || self.entries.len() >= 65_000 {
            return bad("zip too large (no zip64)");
        }
        let offset = self.pos as u32;
        self.local_header(name, 8, 0, 0, 0)?;
        Ok(offset)
    }

    /// Rewrite the local header with the real values and remember the central entry.
    fn patch(&mut self, offset: u32, name: &str, method: u16, crc: u32, csize: u32, usize_: u32) -> Result<()> {
        let end = self.pos;
        self.f.seek(offset as u64)?;
        let saved = self.pos;
        self.pos = offset as u64;
        self.local_header(name, method, crc, csize, usize_)?;
        self.pos = saved;
        self.f.seek(end)?;
        self.entries.push(CdEntry { name: name.to_string(), method, crc, csize, usize_, offset, is_dir: false });
        Ok(())
    }

    fn add_stream(&mut self, name: &str, input: &mut File, track: bool) -> Result<()> {
        let offset = self.entry_start(name)?;
        let mut comp = match self.comp.take() {
            Some(mut c) => {
                c.reset();
                c
            }
            None => alloc::boxed::Box::new(CompressorOxide::new(create_comp_flags_from_zip_params(6, -15, 0))),
        };
        let mut inbuf = vec![0u8; 32 * 1024];
        let mut outbuf = vec![0u8; 32 * 1024];
        let mut sha = Sha256::new();
        let mut crc = crc32fast::Hasher::new();
        let (mut total, mut ctotal) = (0u64, 0u64);
        let mut finished = false;
        while !finished {
            let n = input.read(&mut inbuf)?;
            let flush = if n == 0 { TDEFLFlush::Finish } else { TDEFLFlush::None };
            sha.update(&inbuf[..n]);
            crc.update(&inbuf[..n]);
            total += n as u64;
            let mut off = 0;
            loop {
                let (st, ic, oc) = compress(&mut comp, &inbuf[off..n], &mut outbuf, flush);
                off += ic;
                if oc > 0 {
                    self.f.write_all(&outbuf[..oc])?;
                    ctotal += oc as u64;
                }
                match st {
                    TDEFLStatus::Done => {
                        finished = true;
                        break;
                    }
                    TDEFLStatus::Okay => {
                        if off >= n && oc < outbuf.len() && flush == TDEFLFlush::None {
                            break;
                        }
                    }
                    _ => return bad("deflate failed"),
                }
            }
        }
        self.comp = Some(comp);
        if total > 0xFFFF_0000 || ctotal > 0xFFFF_0000 {
            return bad("file too large for zip (no zip64)");
        }
        self.pos += ctotal;
        if track {
            self.content.add_file(name, total, hex_of(sha));
        }
        self.patch(offset, name, 8, crc.finalize(), ctotal as u32, total as u32)
    }

    pub fn finish(mut self) -> Result<ZipInfo> {
        let cd_start = self.pos;
        let mut cd = Vec::new();
        for e in &self.entries {
            le32(&mut cd, 0x0201_4b50);
            le16(&mut cd, (3 << 8) | 20);
            le16(&mut cd, if e.method == 8 { 20 } else { 10 });
            le16(&mut cd, 0x0800);
            le16(&mut cd, e.method);
            le16(&mut cd, DOS_TIME);
            le16(&mut cd, DOS_DATE);
            le32(&mut cd, e.crc);
            le32(&mut cd, e.csize);
            le32(&mut cd, e.usize_);
            le16(&mut cd, e.name.len() as u16);
            le16(&mut cd, 0);
            le16(&mut cd, 0);
            le16(&mut cd, 0);
            le16(&mut cd, 0);
            le32(&mut cd, if e.is_dir { (0o040755 << 16) | 0x10 } else { 0o100644 << 16 });
            le32(&mut cd, e.offset);
            cd.extend_from_slice(e.name.as_bytes());
        }
        let mut eocd = Vec::new();
        le32(&mut eocd, 0x0605_4b50);
        le16(&mut eocd, 0);
        le16(&mut eocd, 0);
        le16(&mut eocd, self.entries.len() as u16);
        le16(&mut eocd, self.entries.len() as u16);
        le32(&mut eocd, cd.len() as u32);
        le32(&mut eocd, cd_start as u32);
        le16(&mut eocd, 0);
        self.f.write_all(&cd)?;
        self.f.write_all(&eocd)?;
        self.f.sync();
        let size = cd_start + cd.len() as u64 + eocd.len() as u64;
        let content = self.content.finish();
        drop(self.f);
        Ok(ZipInfo { zip_sha: String::new(), content, size })
    }
}

fn hex_of(h: Sha256) -> String {
    crate::util::hex(&h.finalize())
}

/// Build the JKSV zip of a save folder at `out` (meta file first, then entries sorted by path).
/// Directories are only written explicitly when they contain no files.
pub fn write_zip_from_dir(root: &str, meta: &[u8], out: &str) -> Result<ZipInfo> {
    if meta.len() != META_LEN {
        return bad("meta must be 86 bytes");
    }
    let entries = hash::walk_dir(root)?;
    if entries.len() > MAX_ENTRIES {
        return bad("too many files");
    }
    let mut w = ZipWriter::create(out)?;
    w.add_bytes(META_NAME, meta, false)?;
    for (i, e) in entries.iter().enumerate() {
        if e.is_dir {
            w.content.add_dir(&e.path);
            let prefix = format!("{}/", e.path);
            let has_children = entries.get(i + 1).map(|n| n.path.starts_with(&prefix)).unwrap_or(false);
            if !has_children {
                w.add_dir(&e.path)?;
            }
        } else {
            w.add_file_from(&e.path, &host::join(root, &e.path), true)?;
        }
    }
    let mut info = w.finish()?;
    info.zip_sha = hash::sha256_file(out)?;
    Ok(info)
}

// ---- reader ------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub name: String, // without trailing '/'
    pub is_dir: bool,
    method: u16,
    crc: u32,
    csize: u64,
    pub size: u64,
    offset: u64,
}

pub struct ZipReader {
    f: File,
    pub entries: Vec<ZipEntry>,
}

pub fn valid_name(name: &str) -> bool {
    let n = name.strip_suffix('/').unwrap_or(name);
    if n.is_empty() || n.len() > 400 || n.starts_with('/') {
        return false;
    }
    if n.bytes().any(|c| c == b'\\' || c == b':' || c == 0 || c < 32 || c == 127) {
        return false;
    }
    n.split('/').all(|p| !p.is_empty() && p != "." && p != ".." && p.len() <= 255)
}

fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

impl ZipReader {
    pub fn open(path: &str, max_total: u64) -> Result<ZipReader> {
        let mut f = File::open_read(path)?;
        let len = f.size()?;
        if len < 22 {
            return bad("not a zip (too short)");
        }
        let tail_len = len.min(22 + 65_535) as usize;
        let mut tail = vec![0u8; tail_len];
        f.read_at(len - tail_len as u64, &mut tail)?;
        let mut eocd = None;
        for i in (0..=tail_len - 22).rev() {
            if rd32(&tail, i) == 0x0605_4b50 {
                eocd = Some(i);
                break;
            }
        }
        let i = eocd.ok_or_else(|| Error::Bad("not a zip (no end record)".into()))?;
        let count = rd16(&tail, i + 10) as usize;
        let cd_size = rd32(&tail, i + 12) as u64;
        let cd_off = rd32(&tail, i + 16) as u64;
        if rd16(&tail, i + 4) != 0 || count == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_off == 0xFFFF_FFFF {
            return bad("zip64 / multi-disk not supported");
        }
        if cd_off + cd_size > len || count > MAX_ENTRIES {
            return bad("bad zip directory");
        }
        let mut cd = vec![0u8; cd_size as usize];
        f.read_at(cd_off, &mut cd)?;
        let mut entries: Vec<ZipEntry> = Vec::with_capacity(count);
        let mut p = 0usize;
        let mut total = 0u64;
        for _ in 0..count {
            if p + 46 > cd.len() || rd32(&cd, p) != 0x0201_4b50 {
                return bad("bad central directory");
            }
            let flags = rd16(&cd, p + 8);
            let method = rd16(&cd, p + 10);
            let crc = rd32(&cd, p + 16);
            let csize = rd32(&cd, p + 20);
            let usize_ = rd32(&cd, p + 24);
            let nlen = rd16(&cd, p + 28) as usize;
            let xlen = rd16(&cd, p + 30) as usize;
            let clen = rd16(&cd, p + 32) as usize;
            let offset = rd32(&cd, p + 42);
            if p + 46 + nlen + xlen + clen > cd.len() {
                return bad("bad central directory");
            }
            let name = core::str::from_utf8(&cd[p + 46..p + 46 + nlen]).map_err(|_| Error::Bad("name not utf-8".into()))?;
            p += 46 + nlen + xlen + clen;
            if flags & 1 != 0 {
                return bad("encrypted zip");
            }
            if csize == 0xFFFF_FFFF || usize_ == 0xFFFF_FFFF || offset == 0xFFFF_FFFF {
                return bad("zip64 not supported");
            }
            if !valid_name(name) {
                return Err(Error::Bad(format!("unsafe name in zip: {name}")));
            }
            let is_dir = name.ends_with('/');
            if method != 0 && method != 8 {
                return bad("unsupported compression method");
            }
            total += usize_ as u64;
            if total > max_total {
                return bad("zip too large");
            }
            let n = name.trim_end_matches('/').to_string();
            if entries.iter().any(|e| e.name == n) {
                return Err(Error::Bad(format!("duplicate name in zip: {n}")));
            }
            entries.push(ZipEntry { name: n, is_dir, method, crc, csize: csize as u64, size: usize_ as u64, offset: offset as u64 });
        }
        Ok(ZipReader { f, entries })
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.name == name && !e.is_dir)
    }

    /// Stream the decompressed bytes of one entry into `sink`; verifies size and CRC.
    pub fn read_entry(&mut self, idx: usize, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let e = self.entries[idx].clone();
        let mut lh = [0u8; 30];
        self.f.read_at(e.offset, &mut lh)?;
        if rd32(&lh, 0) != 0x0403_4b50 {
            return bad("bad local header");
        }
        let data_off = e.offset + 30 + rd16(&lh, 26) as u64 + rd16(&lh, 28) as u64;
        self.f.seek(data_off)?;
        let mut crc = crc32fast::Hasher::new();
        let mut produced = 0u64;
        let mut emit = |chunk: &[u8], produced: &mut u64| -> Result<()> {
            *produced += chunk.len() as u64;
            if *produced > e.size {
                return bad("entry larger than declared");
            }
            crc.update(chunk);
            sink(chunk)
        };
        let mut remaining = e.csize;
        let mut inbuf = vec![0u8; 16 * 1024];
        if e.method == 0 {
            if e.csize != e.size {
                return bad("stored entry size mismatch");
            }
            while remaining > 0 {
                let want = (remaining as usize).min(inbuf.len());
                if self.f.read_full(&mut inbuf[..want])? != want {
                    return bad("truncated zip");
                }
                remaining -= want as u64;
                emit(&inbuf[..want], &mut produced)?;
            }
        } else {
            let mut d = alloc::boxed::Box::new(DecompressorOxide::new());
            let mut out = vec![0u8; 32 * 1024];
            let (mut in_pos, mut in_len, mut out_pos) = (0usize, 0usize, 0usize);
            loop {
                if in_pos == in_len && remaining > 0 {
                    let want = (remaining as usize).min(inbuf.len());
                    if self.f.read_full(&mut inbuf[..want])? != want {
                        return bad("truncated zip");
                    }
                    remaining -= want as u64;
                    in_pos = 0;
                    in_len = want;
                }
                let flags = if remaining > 0 { inflate_flags::TINFL_FLAG_HAS_MORE_INPUT } else { 0 };
                let (st, ic, oc) = decompress(&mut d, &inbuf[in_pos..in_len], &mut out, out_pos, flags);
                in_pos += ic;
                if oc > 0 {
                    emit(&out[out_pos..out_pos + oc], &mut produced)?;
                    out_pos = (out_pos + oc) & (out.len() - 1);
                }
                match st {
                    TINFLStatus::Done => break,
                    TINFLStatus::NeedsMoreInput | TINFLStatus::HasMoreOutput => {
                        if ic == 0 && oc == 0 && remaining == 0 {
                            return bad("corrupt deflate stream");
                        }
                    }
                    _ => return bad("corrupt deflate stream"),
                }
            }
        }
        if produced != e.size {
            return bad("entry size mismatch");
        }
        if crc.finalize() != e.crc {
            return Err(Error::Bad(format!("crc mismatch: {}", e.name)));
        }
        Ok(())
    }

    /// The 86 meta bytes, if the zip has `.nx_save_meta.bin`.
    pub fn meta(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(i) = self.find(META_NAME) else { return Ok(None) };
        if self.entries[i].size != META_LEN as u64 {
            return bad("meta has wrong size");
        }
        let mut v = Vec::new();
        self.read_entry(i, &mut |c| {
            v.extend_from_slice(c);
            Ok(())
        })?;
        Ok(Some(v))
    }

    /// Content hash (DESIGN section 2); also verifies every CRC.
    pub fn content_hash(&mut self) -> Result<String> {
        let mut ch = ContentHasher::new();
        for i in 0..self.entries.len() {
            let e = self.entries[i].clone();
            if e.is_dir {
                ch.add_dir(&e.name);
            } else if e.name == META_NAME {
                self.read_entry(i, &mut |_| Ok(()))?; // verify only
            } else {
                let mut sha = Sha256::new();
                self.read_entry(i, &mut |c| {
                    sha.update(c);
                    Ok(())
                })?;
                ch.add_file(&e.name, e.size, hex_of(sha));
            }
        }
        Ok(ch.finish())
    }

    /// Extract everything except the meta file under `dest`. `commit` runs after every file
    /// (and every created directory); returning false aborts.
    pub fn extract_to(&mut self, dest: &str, commit: &mut dyn FnMut() -> bool) -> Result<()> {
        for i in 0..self.entries.len() {
            let e = self.entries[i].clone();
            if !e.is_dir && e.name == META_NAME {
                continue;
            }
            let target = host::join(dest, &e.name);
            if e.is_dir {
                host::mkdir_p(&target)?;
                continue;
            }
            host::mkdir_p(host::parent(&target))?;
            let mut out = File::create(&target)?;
            self.read_entry(i, &mut |c| out.write_all(c).map_err(Error::from))?;
            out.sync();
            drop(out);
            if !commit() {
                return bad("commit failed");
            }
        }
        if !commit() {
            return bad("commit failed");
        }
        Ok(())
    }
}

pub fn zip_content_hash(path: &str, max_total: u64) -> Result<String> {
    ZipReader::open(path, max_total)?.content_hash()
}

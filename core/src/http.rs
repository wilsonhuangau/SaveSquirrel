//! Minimal HTTP/1.1 client over the host sockets: Content-Length and chunked responses,
//! request/response bodies streamed from/to files, `Connection: close`, timeouts.

use crate::host::{self, File, Socket};
use crate::util::{Error, Result};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

pub const IO_TIMEOUT_MS: u32 = 20_000;
pub const CONNECT_TIMEOUT_MS: u32 = 5_000;
/// In-memory response bodies (JSON, error pages) are capped at this size.
pub const MAX_MEM_BODY: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Url {
    pub host: String,
    pub port: u16,
    pub base: String, // no trailing slash
    /// `https://`: TLS through the host (the Switch's system ssl service).
    pub tls: bool,
}

pub fn parse_url(s: &str) -> Result<Url> {
    let s = s.trim();
    let (rest, tls) = match (s.strip_prefix("http://"), s.strip_prefix("https://")) {
        (Some(r), _) => (r, false),
        (_, Some(r)) => (r, true),
        _ => return Err(Error::Bad("server url must start with http:// or https://".into())),
    };
    let (auth, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (host, port) = match auth.rfind(':') {
        Some(i) if !auth.ends_with(']') => {
            (&auth[..i], auth[i + 1..].parse::<u16>().map_err(|_| Error::Bad("bad port".into()))?)
        }
        _ => (auth, if tls { 443 } else { 80 }),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return Err(Error::Bad("empty host".into()));
    }
    Ok(Url { host: host.to_string(), port, base: path.trim_end_matches('/').to_string(), tls })
}

pub enum Body<'a> {
    None,
    Bytes(&'a [u8]),
    /// Stream this file (path, length is taken from the file system).
    File(&'a str),
}

pub enum Sink<'a> {
    Mem,
    /// Write 2xx bodies to this file; other statuses are still read into memory.
    File(&'a str),
}

#[derive(Debug, Default)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>, // names lower-cased
    pub body: Vec<u8>,
    pub written: u64,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn json(&self) -> Result<serde_json::Value> {
        serde_json::from_slice(&self.body).map_err(|e| Error::Bad(format!("bad json from server: {e}")))
    }
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    /// Error for non-2xx.
    pub fn into_error(self) -> Error {
        let mut body = self.text();
        body.truncate(300);
        Error::Http { status: self.status, body }
    }
}

pub struct Client {
    pub url: Url,
    pub token: String,
    pub device: String,
}

fn net<T>(r: core::result::Result<T, host::IoError>) -> Result<T> {
    r.map_err(|e| Error::Net(e.0))
}

struct Conn {
    sock: Socket,
    buf: Vec<u8>,
    pos: usize,
}

impl Conn {
    fn fill(&mut self) -> Result<usize> {
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        let mut tmp = [0u8; 8192];
        let n = net(self.sock.recv(&mut tmp, IO_TIMEOUT_MS))?;
        self.buf.extend_from_slice(&tmp[..n]);
        Ok(n)
    }

    fn read_line(&mut self) -> Result<String> {
        loop {
            if let Some(i) = self.buf[self.pos..].iter().position(|&b| b == b'\n') {
                let line = String::from_utf8_lossy(&self.buf[self.pos..self.pos + i]).trim_end_matches('\r').to_string();
                self.pos += i + 1;
                return Ok(line);
            }
            if self.buf.len() - self.pos > 64 * 1024 {
                return Err(Error::Net("header line too long".into()));
            }
            if self.fill()? == 0 {
                return Err(Error::Net("connection closed".into()));
            }
        }
    }

    /// Give up to `max` buffered/received body bytes; empty = EOF.
    fn read_some(&mut self, max: usize) -> Result<Vec<u8>> {
        if self.pos == self.buf.len() && self.fill()? == 0 {
            return Ok(Vec::new());
        }
        let n = (self.buf.len() - self.pos).min(max);
        let v = self.buf[self.pos..self.pos + n].to_vec();
        self.pos += n;
        Ok(v)
    }
}

struct BodyOut<'a> {
    mem: Vec<u8>,
    file: Option<File>,
    written: u64,
    _p: core::marker::PhantomData<&'a ()>,
}

impl BodyOut<'_> {
    fn put(&mut self, data: &[u8]) -> Result<()> {
        self.written += data.len() as u64;
        match &mut self.file {
            Some(f) => f.write_all(data)?,
            None => {
                if self.mem.len() + data.len() > MAX_MEM_BODY {
                    return Err(Error::Bad("response too large".into()));
                }
                self.mem.extend_from_slice(data);
            }
        }
        Ok(())
    }
}

impl Client {
    pub fn new(server: &str, token: &str, device: &str) -> Result<Client> {
        Ok(Client { url: parse_url(server)?, token: token.to_string(), device: device.to_string() })
    }

    pub fn request(&self, method: &str, path: &str, headers: &[(&str, String)], body: Body, sink: Sink) -> Result<Response> {
        let sock = net(Socket::connect(&self.url.host, self.url.port, CONNECT_TIMEOUT_MS, self.url.tls))?;
        let mut conn = Conn { sock, buf: Vec::new(), pos: 0 };

        let (body_len, mut body_file): (u64, Option<File>) = match &body {
            Body::None => (0, None),
            Body::Bytes(b) => (b.len() as u64, None),
            Body::File(p) => {
                let mut f = File::open_read(p)?;
                (f.size()?, Some(f))
            }
        };
        let default_port = if self.url.tls { 443 } else { 80 };
        let host_hdr = if self.url.port == default_port { self.url.host.clone() } else { format!("{}:{}", self.url.host, self.url.port) };
        let mut head = format!("{method} {}{path} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\nUser-Agent: savesync-core\r\n", self.url.base);
        if !self.token.is_empty() {
            head.push_str(&format!("Authorization: Bearer {}\r\n", self.token));
        }
        if !self.device.is_empty() {
            head.push_str(&format!("X-Device: {}\r\n", self.device));
        }
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        if !matches!(body, Body::None) || method == "POST" || method == "PUT" {
            head.push_str(&format!("Content-Length: {body_len}\r\n"));
        }
        head.push_str("\r\n");
        net(conn.sock.send_all(head.as_bytes(), IO_TIMEOUT_MS))?;
        match &body {
            Body::None => {}
            Body::Bytes(b) => net(conn.sock.send_all(b, IO_TIMEOUT_MS))?,
            Body::File(_) => {
                let f = body_file.as_mut().unwrap();
                let mut buf = vec![0u8; 32 * 1024];
                let mut left = body_len;
                while left > 0 {
                    let want = (left as usize).min(buf.len());
                    let n = f.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(Error::Io("file shrank while uploading".into()));
                    }
                    net(conn.sock.send_all(&buf[..n], IO_TIMEOUT_MS))?;
                    left -= n as u64;
                }
            }
        }

        // status line + headers
        let status_line = conn.read_line()?;
        let mut parts = status_line.split_whitespace();
        let proto = parts.next().unwrap_or("");
        if !proto.starts_with("HTTP/1.") {
            return Err(Error::Net(format!("bad status line: {status_line}")));
        }
        let status: u16 = parts.next().and_then(|s| s.parse().ok()).ok_or_else(|| Error::Net("bad status".into()))?;
        let mut resp = Response { status, ..Default::default() };
        loop {
            let l = conn.read_line()?;
            if l.is_empty() {
                break;
            }
            if let Some(i) = l.find(':') {
                resp.headers.push((l[..i].trim().to_ascii_lowercase(), l[i + 1..].trim().to_string()));
            }
        }

        let no_body = method == "HEAD" || status == 204 || status == 304 || (100..200).contains(&status);
        let mut out = BodyOut { mem: Vec::new(), file: None, written: 0, _p: core::marker::PhantomData };
        if let (Sink::File(p), true) = (&sink, (200..300).contains(&status)) {
            out.file = Some(File::create(p)?);
        }
        if !no_body {
            let chunked = resp.header("transfer-encoding").map(|v| v.to_ascii_lowercase().contains("chunked")).unwrap_or(false);
            let clen = resp.header("content-length").and_then(|v| v.parse::<u64>().ok());
            if chunked {
                loop {
                    let l = conn.read_line()?;
                    let size_s = l.split(';').next().unwrap_or("").trim();
                    let size = u64::from_str_radix(size_s, 16).map_err(|_| Error::Net("bad chunk size".into()))?;
                    if size == 0 {
                        loop {
                            // trailers
                            if conn.read_line()?.is_empty() {
                                break;
                            }
                        }
                        break;
                    }
                    let mut left = size;
                    while left > 0 {
                        let d = conn.read_some(left.min(64 * 1024) as usize)?;
                        if d.is_empty() {
                            return Err(Error::Net("connection closed mid-body".into()));
                        }
                        left -= d.len() as u64;
                        out.put(&d)?;
                    }
                    conn.read_line()?; // CRLF after the chunk
                }
            } else if let Some(mut left) = clen {
                while left > 0 {
                    let d = conn.read_some(left.min(64 * 1024) as usize)?;
                    if d.is_empty() {
                        return Err(Error::Net("connection closed mid-body".into()));
                    }
                    left -= d.len() as u64;
                    out.put(&d)?;
                }
            } else {
                loop {
                    let d = conn.read_some(64 * 1024)?;
                    if d.is_empty() {
                        break;
                    }
                    out.put(&d)?;
                }
            }
        }
        resp.written = out.written;
        if let Some(f) = out.file.as_mut() {
            f.sync();
        }
        resp.body = out.mem;
        Ok(resp)
    }

    pub fn get_json(&self, path: &str) -> Result<serde_json::Value> {
        let r = self.request("GET", path, &[], Body::None, Sink::Mem)?;
        if !r.ok() {
            return Err(r.into_error());
        }
        r.json()
    }

    pub fn send_json(&self, method: &str, path: &str, body: &serde_json::Value) -> Result<Response> {
        let bytes = serde_json::to_vec(body).map_err(|e| Error::Bad(e.to_string()))?;
        self.request(method, path, &[("Content-Type", "application/json".to_string())], Body::Bytes(&bytes), Sink::Mem)
    }
}

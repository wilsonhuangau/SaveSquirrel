//! The virtual JKSV WebDAV view (`/dav`).
//!
//! Reads (OPTIONS, PROPFIND, GET, HEAD) are served by `dav-server` through the read-only
//! [`JksvFs`] filesystem. Writes are not file operations in this view (a PUT is an *ingest*,
//! a DELETE removes a revision, ...), so they are handled here with exact status codes.

use crate::tenant::Tenant;
use crate::app::{UploadError, empty, stream_to_tmp, text};
use crate::archive::inspect_zip;
use crate::store::{CommitReq, DavEntry, DavFolder, Store, StoreError, nickname_from_filename};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use dav_server::davpath::DavPath;
use dav_server::fs::{
    DavDirEntry, DavFile, DavFileSystem, DavMetaData, FsError, FsFuture, FsResult, FsStream, OpenOptions, ReadDirMeta,
};
use futures_util::{FutureExt, stream};
use percent_encoding::percent_decode_str;
use std::io::SeekFrom;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

// ---------------- filesystem ----------------

#[derive(Clone)]
pub struct JksvFs {
    store: Arc<Store>,
}

impl JksvFs {
    pub fn new(store: Arc<Store>) -> JksvFs {
        JksvFs { store }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Md {
    pub len: u64,
    pub mtime: i64,
    pub dir: bool,
    pub etag: Option<String>,
}

impl DavMetaData for Md {
    fn len(&self) -> u64 {
        self.len
    }
    fn modified(&self) -> FsResult<SystemTime> {
        Ok(UNIX_EPOCH + Duration::from_secs(self.mtime.max(0) as u64))
    }
    fn is_dir(&self) -> bool {
        self.dir
    }
    fn is_symlink(&self) -> bool {
        false
    }
    fn etag(&self) -> Option<String> {
        self.etag.clone().or_else(|| {
            let t = self.mtime.max(0) as u64;
            Some(if self.dir { format!("{t:x}") } else { format!("{:x}-{t:x}", self.len) })
        })
    }
}

enum Node {
    Root,
    Folder(DavFolder),
    File(DavEntry),
}

fn components(path: &DavPath) -> FsResult<Vec<String>> {
    let s = std::str::from_utf8(path.as_bytes()).map_err(|_| FsError::NotFound)?;
    Ok(s.split('/').filter(|c| !c.is_empty()).map(String::from).collect())
}

impl JksvFs {
    fn resolve(&self, path: &DavPath) -> FsResult<Node> {
        let c = components(path)?;
        match c.as_slice() {
            [] => Ok(Node::Root),
            [f] => self.store.dav_resolve(f).map(Node::Folder).ok_or(FsError::NotFound),
            [f, file] => {
                let folder = self.store.dav_resolve(f).ok_or(FsError::NotFound)?;
                let title = folder.title.ok_or(FsError::NotFound)?;
                self.store
                    .dav_entries(&title)
                    .into_iter()
                    .find(|e| &e.name == file)
                    .map(Node::File)
                    .ok_or(FsError::NotFound)
            }
            _ => Err(FsError::NotFound),
        }
    }

    fn md(&self, n: &Node) -> Md {
        match n {
            Node::Root => Md { len: 0, mtime: self.store.now(), dir: true, etag: None },
            Node::Folder(f) => Md { len: 0, mtime: f.mtime, dir: true, etag: None },
            Node::File(e) => Md { len: e.rev.size, mtime: e.rev.saved_at, dir: false, etag: None },
        }
    }
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub name: String,
    pub md: Md,
}

impl DavDirEntry for Entry {
    fn name(&self) -> Vec<u8> {
        self.name.clone().into_bytes()
    }
    fn metadata(&'_ self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        futures_util::future::ready(Ok(Box::new(self.md.clone()) as Box<dyn DavMetaData>)).boxed()
    }
}

#[derive(Debug)]
pub(crate) struct ReadFile {
    pub f: tokio::fs::File,
    pub md: Md,
}

impl DavFile for ReadFile {
    fn metadata(&'_ mut self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        let md = self.md.clone();
        async move { Ok(Box::new(md) as Box<dyn DavMetaData>) }.boxed()
    }
    fn write_buf(&'_ mut self, _buf: Box<dyn bytes::Buf + Send>) -> FsFuture<'_, ()> {
        async { Err(FsError::Forbidden) }.boxed()
    }
    fn write_bytes(&'_ mut self, _buf: Bytes) -> FsFuture<'_, ()> {
        async { Err(FsError::Forbidden) }.boxed()
    }
    fn read_bytes(&'_ mut self, count: usize) -> FsFuture<'_, Bytes> {
        async move {
            let mut buf = vec![0u8; count.min(1 << 20)];
            let n = self.f.read(&mut buf).await.map_err(|_| FsError::GeneralFailure)?;
            buf.truncate(n);
            Ok(Bytes::from(buf))
        }
        .boxed()
    }
    fn seek(&'_ mut self, pos: SeekFrom) -> FsFuture<'_, u64> {
        async move { self.f.seek(pos).await.map_err(|_| FsError::GeneralFailure) }.boxed()
    }
    fn flush(&'_ mut self) -> FsFuture<'_, ()> {
        async { Ok(()) }.boxed()
    }
}

impl DavFileSystem for JksvFs {
    fn open<'a>(&'a self, path: &'a DavPath, options: OpenOptions) -> FsFuture<'a, Box<dyn DavFile>> {
        async move {
            if options.write || options.append || options.create || options.create_new || options.truncate {
                return Err(FsError::Forbidden);
            }
            match self.resolve(path)? {
                Node::File(e) => {
                    let (file, _) = self.store.open_rev(&e.profile, &e.title, Some(e.rev.rev)).map_err(|_| FsError::NotFound)?;
                    let md = self.md(&Node::File(e));
                    Ok(Box::new(ReadFile { f: tokio::fs::File::from_std(file), md }) as Box<dyn DavFile>)
                }
                _ => Err(FsError::Forbidden),
            }
        }
        .boxed()
    }

    fn read_dir<'a>(&'a self, path: &'a DavPath, _meta: ReadDirMeta) -> FsFuture<'a, FsStream<Box<dyn DavDirEntry>>> {
        async move {
            let mut out: Vec<Box<dyn DavDirEntry>> = vec![];
            match self.resolve(path)? {
                Node::Root => {
                    for (name, mtime) in self.store.dav_folders() {
                        out.push(Box::new(Entry { name, md: Md { len: 0, mtime, dir: true, etag: None } }));
                    }
                }
                Node::Folder(f) => {
                    if let Some(t) = f.title {
                        for e in self.store.dav_entries(&t) {
                            let md = self.md(&Node::File(e.clone()));
                            out.push(Box::new(Entry { name: e.name, md }));
                        }
                    }
                }
                Node::File(_) => return Err(FsError::Forbidden),
            }
            Ok(Box::pin(stream::iter(out.into_iter().map(Ok))) as FsStream<Box<dyn DavDirEntry>>)
        }
        .boxed()
    }

    fn metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        async move {
            let n = self.resolve(path)?;
            Ok(Box::new(self.md(&n)) as Box<dyn DavMetaData>)
        }
        .boxed()
    }

    fn symlink_metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        self.metadata(path)
    }
}

// ---------------- request handling ----------------

fn segments(path: &str) -> Option<Vec<String>> {
    let rest = path.strip_prefix("/dav")?;
    let mut out = vec![];
    for s in rest.split('/').filter(|s| !s.is_empty()) {
        let d = percent_decode_str(s).decode_utf8().ok()?.to_string();
        if d == "." || d == ".." || d.contains('/') || d.contains('\0') {
            return None;
        }
        out.push(d);
    }
    Some(out)
}

fn valid_folder_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 128 && !n.chars().any(|c| c.is_control() || c == '\\')
}

pub async fn handle(st: Arc<Tenant>, req: Request) -> Response {
    let Some(segs) = segments(req.uri().path()) else {
        return text(StatusCode::BAD_REQUEST, "bad path\n");
    };
    let m = req.method().clone();
    match m.as_str() {
        "OPTIONS" | "PROPFIND" | "GET" | "HEAD" => {
            let resp = st.dav.handle(req).await;
            let (mut parts, body) = resp.into_parts();
            if m == Method::OPTIONS {
                parts.headers.insert(header::ALLOW, "OPTIONS, GET, HEAD, PROPFIND, PUT, DELETE, MKCOL".parse().unwrap());
            }
            Response::from_parts(parts, Body::new(body))
        }
        "PUT" => put(st, req, segs).await,
        "DELETE" => delete(st, segs).await,
        "MKCOL" => mkcol(st, req, segs).await,
        "MOVE" | "COPY" | "PROPPATCH" => text(StatusCode::FORBIDDEN, "not allowed in the SaveSquirrel view\n"),
        _ => text(StatusCode::METHOD_NOT_ALLOWED, "method not allowed\n"),
    }
}

async fn mkcol(st: Arc<Tenant>, req: Request, segs: Vec<String>) -> Response {
    // MKCOL with a body is not supported (RFC 4918)
    if req.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).is_some_and(|v| v != "0") {
        return text(StatusCode::UNSUPPORTED_MEDIA_TYPE, "MKCOL body not supported\n");
    }
    match segs.as_slice() {
        [] => text(StatusCode::METHOD_NOT_ALLOWED, "exists\n"),
        [name] => {
            if !valid_folder_name(name) {
                return text(StatusCode::BAD_REQUEST, "bad folder name\n");
            }
            if st.store.dav_resolve(name).is_some() {
                return text(StatusCode::METHOD_NOT_ALLOWED, "exists\n");
            }
            match st.store.add_pending(name) {
                Ok(()) => empty(StatusCode::CREATED),
                Err(e) => internal(e),
            }
        }
        _ => text(StatusCode::FORBIDDEN, "cannot create folders inside a title folder\n"),
    }
}

fn internal(e: StoreError) -> Response {
    tracing::error!("dav internal: {e:?}");
    text(StatusCode::INTERNAL_SERVER_ERROR, "internal error\n")
}

async fn delete(st: Arc<Tenant>, segs: Vec<String>) -> Response {
    let [folder, file] = segs.as_slice() else {
        // DELETE of a folder (or the root)
        return match segs.as_slice() {
            [f] if st.store.dav_resolve(f).is_none() => text(StatusCode::NOT_FOUND, "not found\n"),
            _ => text(StatusCode::FORBIDDEN, "folders cannot be deleted\n"),
        };
    };
    let Some(title) = st.store.dav_resolve(folder).and_then(|f| f.title) else {
        return text(StatusCode::NOT_FOUND, "not found\n");
    };
    let Some(e) = st.store.dav_entries(&title).into_iter().find(|e| &e.name == file) else {
        return text(StatusCode::NOT_FOUND, "not found\n");
    };
    match st.store.delete_rev(&e.profile, &e.title, e.rev.rev) {
        Ok(()) => {
            st.store.log("delete_rev", "jksv", &e.profile, &e.title, Some(e.rev.rev), "");
            empty(StatusCode::NO_CONTENT)
        }
        Err(StoreError::HeadRev) => text(StatusCode::FORBIDDEN, "the current (head) revision cannot be deleted\n"),
        Err(StoreError::NotFound(_)) => text(StatusCode::NOT_FOUND, "not found\n"),
        Err(e) => internal(e),
    }
}

async fn put(st: Arc<Tenant>, req: Request, segs: Vec<String>) -> Response {
    let [folder, file] = segs.as_slice() else {
        return text(StatusCode::FORBIDDEN, "upload zips into a title folder\n");
    };
    if !valid_folder_name(folder) || !valid_folder_name(file) {
        return text(StatusCode::BAD_REQUEST, "bad name\n");
    }
    if !file.to_lowercase().ends_with(".zip") {
        return text(StatusCode::UNSUPPORTED_MEDIA_TYPE, "only .zip files are accepted\n");
    }
    let (parts, body) = req.into_parts();
    let up = match stream_to_tmp(&st, body, &parts.headers).await {
        Ok(u) => u,
        Err(UploadError::TooBig) => return text(StatusCode::PAYLOAD_TOO_LARGE, "too big\n"),
        Err(UploadError::Quota) => return text(StatusCode::PAYLOAD_TOO_LARGE, "storage quota exceeded\n"),
        Err(UploadError::Io(m)) => {
            tracing::warn!("dav upload failed: {m}");
            return text(StatusCode::INTERNAL_SERVER_ERROR, "upload failed\n");
        }
    };
    let (folder, file) = (folder.clone(), file.clone());
    let res = tokio::task::spawn_blocking(move || -> Response {
        let ins = match inspect_zip(&up.tmp.path, st.cfg.max_bytes.saturating_mul(4)) {
            Ok(i) => i,
            Err(e) => return text(StatusCode::UNSUPPORTED_MEDIA_TYPE, &format!("{e}\n")),
        };
        let title = ins.meta.title_hex();
        let uid = ins.meta.uid_hex();
        let profile = match st.store.jksv_group(&uid, &nickname_from_filename(&file)) {
            Ok(p) => p,
            Err(e) => return internal(e),
        };
        if let Err(e) = st.store.note_alias(&title, &folder) {
            return internal(e);
        }
        let req = CommitReq {
            profile: profile.id,
            title,
            zip_sha: up.sha256.clone(),
            content: ins.content,
            size: up.size,
            base_rev: 0,
            force: true,
            device: "jksv".into(),
            uid,
            saved_at: None,
            note: String::new(),
            coalesce: None,
        };
        let group = req.profile.clone();
        let t = req.title.clone();
        match st.store.commit(&req, &up.tmp.path) {
            Ok(c) => {
                if !c.unchanged() {
                    st.store.log("jksv_upload", "jksv", &group, &t, Some(c.rev().rev), &file);
                }
                empty(StatusCode::CREATED)
            }
            Err(e) => internal(e),
        }
    })
    .await;
    res.unwrap_or_else(|_| text(StatusCode::INTERNAL_SERVER_ERROR, "internal error\n"))
}

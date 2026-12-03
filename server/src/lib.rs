//! SaveSquirrel server: accounts + per-account tenants (`/api/v2` sync API, JKSV WebDAV view at
//! `/dav`, NX2Apple at `/nx2apple`), game library and play time, web UI at `/`.
#![allow(clippy::result_large_err, clippy::collapsible_if)]
pub mod accounts;
pub mod activity;
pub mod admin;
pub mod api;
pub mod app;
pub mod archive;
pub mod authapi;
pub mod config;
pub mod dav;
pub mod dmsync;
pub mod libapi;
pub mod library;
pub mod nx2apple;
pub mod pairing;
pub mod playtime;
pub mod store;
pub mod tenant;

pub use app::{AppState, build};
pub use config::Config;

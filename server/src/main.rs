use savesync_server::Config;
use std::io::{Read, Write};

fn healthcheck(cfg: &Config) -> bool {
    let addr = cfg.listen_addr().replace("0.0.0.0", "127.0.0.1");
    let Ok(mut s) = std::net::TcpStream::connect(&addr) else { return false };
    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(4)));
    let _ = cfg;
    let req = "GET /api/v2/auth/config HTTP/1.0\r\nHost: localhost\r\n\r\n".to_string();
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    buf.starts_with("HTTP/1.0 200") || buf.starts_with("HTTP/1.1 200")
}

#[tokio::main]
async fn main() {
    let cfg = Config::from_env();
    if std::env::args().nth(1).as_deref() == Some("--healthcheck") {
        std::process::exit(if healthcheck(&cfg) { 0 } else { 1 });
    }
    tracing_subscriber::fmt().with_target(false).with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr())).init();
    if cfg.token.is_empty() {
        tracing::warn!("SAVESYNC_TOKEN not set: only paired consoles can sync (no master token)");
    }
    let (app, state) = match savesync_server::build(cfg.clone()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("cannot open data dir {}: {e}", cfg.data.display());
            std::process::exit(1);
        }
    };
    let addr = cfg.listen_addr();
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot listen on {addr}: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!(
        "savesync-server {} on {addr}, data {}, keep {} revisions, max {} MiB",
        savesync_server::store::VERSION,
        cfg.data.display(),
        cfg.keep,
        cfg.max_bytes >> 20
    );
    let st2 = state.clone();
    tokio::spawn(async move {
        let mut t = tokio::time::interval(std::time::Duration::from_secs(3600));
        t.tick().await;
        loop {
            t.tick().await;
            let s = st2.clone();
            let _ = tokio::task::spawn_blocking(move || s.maintenance()).await;
        }
    });
    // titledb: shortly after start, then daily (DESIGN 9.3)
    let st3 = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        let mut t = tokio::time::interval(std::time::Duration::from_secs(86400));
        loop {
            t.tick().await;
            if st3.library.regions().is_empty() {
                continue;
            }
            let s = st3.clone();
            let wanted = tokio::task::spawn_blocking(move || s.wanted_titles()).await.unwrap_or_default();
            st3.library.clone().refresh(wanted, true).await;
        }
    });
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    if let Err(e) = axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).with_graceful_shutdown(shutdown).await {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}

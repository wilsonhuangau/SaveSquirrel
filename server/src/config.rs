use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub listen: String,
    pub data: PathBuf,
    /// device bearer token (required)
    pub token: String,
    /// web UI + WebDAV basic auth
    pub user: String,
    pub pass: String,
    pub keep: usize,
    pub max_bytes: u64,
    /// take the client IP from X-Forwarded-For (behind a reverse proxy)
    pub trust_proxy: bool,
    /// e.g. https://saves.example.com (shown in the UI; https => Secure cookies)
    pub public_url: String,
    /// URL consoles use (plain http; consoles cannot do TLS), e.g. http://saves.example.com:8080
    pub console_url: String,
    /// titledb regions, e.g. "CN.zh,HK.zh,US.en"; "off" disables scraping
    pub titledb: String,
    /// titledb base URL
    pub titledb_url: String,
}

fn env(k: &str, def: &str) -> String {
    match std::env::var(k) {
        Ok(v) if !v.is_empty() => v,
        _ => def.to_string(),
    }
}

impl Config {
    pub fn from_env() -> Config {
        let keep = env("SAVESYNC_KEEP", "30").parse().unwrap_or(30);
        let max_mb: u64 = env("SAVESYNC_MAX_MB", "512").parse().unwrap_or(512);
        Config {
            listen: env("SAVESYNC_LISTEN", ":8080"),
            data: PathBuf::from(env("SAVESYNC_DATA", "/data")),
            token: env("SAVESYNC_TOKEN", ""),
            user: env("SAVESYNC_USER", "admin"),
            pass: env("SAVESYNC_PASS", ""),
            keep,
            max_bytes: max_mb << 20,
            trust_proxy: matches!(env("SAVESYNC_TRUST_PROXY", "0").as_str(), "1" | "true" | "yes"),
            public_url: env("SAVESYNC_PUBLIC_URL", "").trim_end_matches('/').to_string(),
            console_url: env("SAVESYNC_CONSOLE_URL", "").trim_end_matches('/').to_string(),
            titledb: env("SAVESYNC_TITLEDB", "CN.zh,HK.zh,US.en"),
            titledb_url: env("SAVESYNC_TITLEDB_URL", "https://raw.githubusercontent.com/blawar/titledb/master").trim_end_matches('/').to_string(),
        }
    }

    /// `:8080` -> `0.0.0.0:8080`
    pub fn listen_addr(&self) -> String {
        if self.listen.starts_with(':') { format!("0.0.0.0{}", self.listen) } else { self.listen.clone() }
    }
}

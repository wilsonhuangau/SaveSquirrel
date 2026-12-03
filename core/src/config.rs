//! `config.ini`: `key=value` lines, `#`/`;` comments, optional `[section]` headers ignored.

use alloc::string::{String, ToString};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub server: String,
    pub token: String,
    pub device: String,
    pub idle_interval: u32,
    pub relaunch: bool,
    pub enabled: bool,
    pub max_mb: u64,
    /// one-shot pairing code put into config.ini by hand (DESIGN 9.5); never written back
    pub pair_code: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            server: String::new(),
            token: String::new(),
            device: String::new(),
            idle_interval: 300,
            relaunch: true,
            enabled: true,
            max_mb: 512,
            pair_code: String::new(),
        }
    }
}

fn truthy(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

pub fn parse(text: &str) -> Config {
    let mut c = Config::default();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
            continue;
        }
        let Some(i) = line.find('=') else { continue };
        let (k, v) = (line[..i].trim().to_ascii_lowercase(), line[i + 1..].trim());
        match k.as_str() {
            "server" => c.server = v.trim_end_matches('/').to_string(),
            "token" => c.token = v.to_string(),
            "device" => c.device = v.to_string(),
            "idle_interval" => c.idle_interval = v.parse().unwrap_or(300),
            "relaunch" => c.relaunch = truthy(v),
            "enabled" => c.enabled = truthy(v),
            "max_mb" => c.max_mb = v.parse().unwrap_or(512),
            "pair_code" => c.pair_code = v.to_string(),
            _ => {}
        }
    }
    c
}

/// config.ini text written by the core (the only writer).
pub fn render(c: &Config) -> String {
    alloc::format!(
        "server={}\ntoken={}\ndevice={}\nenabled={}\nrelaunch={}\nidle_interval={}\nmax_mb={}\n",
        c.server, c.token, c.device, c.enabled as u8, c.relaunch as u8, c.idle_interval, c.max_mb
    )
}

/// Device name rules: 1-32 chars after trimming, no control characters, no '/'.
pub fn valid_device(n: &str) -> bool {
    let t = n.trim();
    !t.is_empty() && t.chars().count() <= 32 && t == n && !t.chars().any(|c| c.is_control() || c == '/')
}

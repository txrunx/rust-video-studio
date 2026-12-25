use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Everything that changes from one client to the next, read from `client.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub client: Client,
    #[serde(default)]
    pub colors: Colors,
    #[serde(default)]
    pub server: Server,
    #[serde(default)]
    pub apps: Apps,
    #[serde(default)]
    pub video: Video,
    #[serde(default)]
    pub ai: Ai,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub name: String,
    #[serde(default)]
    pub tagline: String,
    /// Image path, relative to the settings file.
    pub logo: Option<PathBuf>,
    /// Time zone for dates on the pages, like "+05:30".
    #[serde(default)]
    pub utc_offset: UtcOffset,
}

/// Minutes ahead of UTC.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(try_from = "String")]
pub struct UtcOffset(pub i64);

impl TryFrom<String> for UtcOffset {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        let bad = || format!("utc_offset must look like +05:30, got {text:?}");
        let (sign, rest) = match text.as_bytes().first() {
            Some(b'+') => (1, &text[1..]),
            Some(b'-') => (-1, &text[1..]),
            _ => return Err(bad()),
        };
        let (hours, minutes) = rest.split_once(':').ok_or_else(bad)?;
        let digits = |s: &str| if s.len() == 2 { s.parse::<u8>().ok() } else { None };
        match (digits(hours), digits(minutes)) {
            (Some(h), Some(m)) if h <= 14 && m < 60 => Ok(Self(sign * (i64::from(h) * 60 + i64::from(m)))),
            _ => Err(bad()),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Colors {
    pub primary: String,
    pub sidebar: String,
}

impl Default for Colors {
    fn default() -> Self {
        Self { primary: "#2563eb".into(), sidebar: "#101828".into() }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub address: String,
    pub data_file: PathBuf,
    /// Turn on when the site is served over HTTPS.
    pub secure_cookies: bool,
    /// The address people type, like "https://example.com". Used in links that leave this site.
    pub site: String,
}

/// "https://example.com", without anything after the name.
fn is_site(address: &str) -> bool {
    let host = address.strip_prefix("https://").or_else(|| address.strip_prefix("http://")).unwrap_or("");
    !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
}

impl Server {
    fn check(&self) -> Result<(), String> {
        if self.site.is_empty() || is_site(&self.site) { return Ok(()) }
        Err("server.site must look like https://example.com, with nothing after the name".into())
    }

}

impl Default for Server {
    fn default() -> Self {
        Self { address: "127.0.0.1:8080".into(), data_file: "data/app.redb".into(), secure_cookies: false, site: String::new() }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Apps {
    pub video: bool,
}

impl Apps {
    pub fn use_alerts(&self) -> bool {
        let users = [
            self.video,
        ];
        users.contains(&true)
    }
}

impl Default for Apps {
    fn default() -> Self {
        Self {
            video: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Video {
    /// Videos, and the long ones that clips are cut from, are deleted after this many days. 0 keeps them.
    pub keep_days: u64,
    /// The longest video that clips can be cut from.
    pub most_minutes: u64,
    /// The largest file.
    pub most_megabytes: usize,
    /// The longest video that is made.
    pub most_film_minutes: u64,
    /// What the AI may cost, in US dollars.
    pub most_per_month: f64,
}

impl Default for Video {
    fn default() -> Self {
        Self { keep_days: 0, most_minutes: 180, most_megabytes: 2000, most_film_minutes: 10, most_per_month: 50.0 }
    }
}

impl Video {
    fn check(&self) -> Result<(), String> {
        if self.keep_days <= 3650 && (1..=600).contains(&self.most_minutes) && (1..=4000).contains(&self.most_megabytes) && (1..=30).contains(&self.most_film_minutes) && self.most_per_month > 0.0 { Ok(()) } else { Err("video.keep_days must be 3650 at most, video.most_minutes 1 to 600, video.most_megabytes 1 to 4000, video.most_film_minutes 1 to 30, and video.most_per_month more than 0".into()) }
    }
}

/// The AI. Its key comes from the environment variable ANTHROPIC_API_KEY, or AI_KEY for another server.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ai {
    pub model: String,
    /// How long it thinks: low, medium, high, xhigh or max.
    pub effort: String,
    /// Another server that understands the same requests. Empty is Claude.
    pub base_url: String,
    /// US dollars per million tokens.
    pub price_in: f64,
    pub price_cached: f64,
    pub price_out: f64,
}

impl Default for Ai {
    fn default() -> Self {
        Self { model: "claude-opus-5-6".into(), effort: "medium".into(), base_url: String::new(), price_in: 4.0, price_cached: 0.2, price_out: 20.0 }
    }
}

impl Ai {
    fn check(&self) -> Result<(), String> {
        if self.model.trim().is_empty() { return Err("ai.model must not be empty".into()) }
        if !["low", "medium", "high", "xhigh", "max"].contains(&self.effort.as_str()) { return Err("ai.effort must be low, medium, high, xhigh or max".into()) }
        if [self.price_in, self.price_cached, self.price_out].iter().any(|p| !(0.0..=10_000.0).contains(p)) { return Err("The prices in [ai] must be 0 or more".into()) }
        if self.base_url.is_empty() || self.base_url.starts_with("http://") || self.base_url.starts_with("https://") { Ok(()) } else { Err("ai.base_url must start with http:// or https://".into()) }
    }
}

pub struct Logo {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if config.client.name.trim().is_empty() {
            return Err("client.name must not be empty".into());
        }
        for (key, value) in [("primary", &config.colors.primary), ("sidebar", &config.colors.sidebar)] {
            let hex = value.strip_prefix('#').unwrap_or("");
            if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("colors.{key} must look like #2563eb, got {value:?}"));
            }
        }
        config.server.check()?;
        config.video.check()?;
        config.ai.check()?;
        Ok(config)
    }

    /// Reads the file and makes its relative paths relative to its own folder.
    pub fn load(path: &Path) -> Result<(Self, Option<Logo>), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let mut config = Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let folder = path.parent().unwrap_or(Path::new(""));
        config.server.data_file = folder.join(&config.server.data_file);
        let logo = match &config.client.logo {
            None => None,
            Some(file) => Some(Logo::load(&folder.join(file))?),
        };
        Ok((config, logo))
    }
}

impl Logo {
    fn load(path: &Path) -> Result<Self, String> {
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let content_type = match extension.as_str() {
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            _ => return Err(format!("client.logo must be svg, png, jpg or webp: {}", path.display())),
        };
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read logo {}: {e}", path.display()))?;
        Ok(Self { content_type, bytes })
    }
}

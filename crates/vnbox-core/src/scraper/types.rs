use std::fmt;
use std::time::Duration;

use crate::models::ScraperSettings;

pub const DEFAULT_LIMIT: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrapeSource {
    Vndb,
    Bangumi,
}

impl ScrapeSource {
    pub const ALL: [Self; 2] = [Self::Vndb, Self::Bangumi];

    pub fn id(self) -> &'static str {
        match self {
            Self::Vndb => "vndb",
            Self::Bangumi => "bangumi",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Vndb => "VNDB",
            Self::Bangumi => "Bangumi 番组计划",
        }
    }

    pub fn domain(self) -> &'static str {
        match self {
            Self::Vndb => "vndb.org",
            Self::Bangumi => "bgm.tv",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }
}

/// 标题 / 标签语言偏好（`ScraperSettings.preferred_language`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreferredLanguage {
    ZhCn,
    JaJp,
    Original,
}

impl PreferredLanguage {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "ja-JP" => Self::JaJp,
            "original" => Self::Original,
            _ => Self::ZhCn,
        }
    }
}

/// 一次检索 / 详情请求的参数。
#[derive(Clone)]
pub struct ScrapeOptions {
    pub language: PreferredLanguage,
    pub limit: usize,
    pub timeout: Duration,
    pub include_spoilers: bool,
    pub download_fanart: bool,
    pub bangumi_api_key: String,
    pub steamgriddb_api_key: String,
    pub proxy: String,
}

fn redact_secret(value: &str) -> &'static str {
    if value.is_empty() { "" } else { "[REDACTED]" }
}

fn redact_proxy(proxy: &str) -> &str {
    if proxy.contains('@') {
        "[REDACTED]"
    } else {
        proxy
    }
}

impl fmt::Debug for ScrapeOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScrapeOptions")
            .field("language", &self.language)
            .field("limit", &self.limit)
            .field("timeout", &self.timeout)
            .field("include_spoilers", &self.include_spoilers)
            .field("download_fanart", &self.download_fanart)
            .field("bangumi_api_key", &redact_secret(&self.bangumi_api_key))
            .field(
                "steamgriddb_api_key",
                &redact_secret(&self.steamgriddb_api_key),
            )
            .field("proxy", &redact_proxy(&self.proxy))
            .finish()
    }
}

impl ScrapeOptions {
    pub fn from_settings(settings: &ScraperSettings) -> Self {
        Self {
            language: PreferredLanguage::parse(&settings.preferred_language),
            limit: DEFAULT_LIMIT,
            timeout: Duration::from_secs(u64::from(settings.timeout_seconds.max(1))),
            include_spoilers: false,
            download_fanart: settings.download_fanart,
            bangumi_api_key: settings.bangumi_api_key.trim().to_string(),
            steamgriddb_api_key: settings.steamgriddb_api_key.trim().to_string(),
            proxy: settings.proxy_url.trim().to_string(),
        }
    }

    /// 非空的代理地址。
    pub fn proxy(&self) -> Option<&str> {
        Some(self.proxy.as_str()).filter(|p| !p.is_empty())
    }
}

/// 刮削返回的标准化视觉小说元数据。
#[derive(Clone, Debug)]
pub struct ScrapedMetadata {
    /// 候选条目唯一键，如 `vndb:v20424`。
    pub id: String,
    pub source: ScrapeSource,
    pub external_id: String,
    pub vndb_id: Option<String>,
    pub bangumi_id: Option<i64>,
    /// 与检索词的匹配度（0-100）。
    pub match_score: u32,
    pub title: String,
    pub original_title: Option<String>,
    pub aliases: Vec<String>,
    pub developer: Option<String>,
    pub release_date: Option<String>,
    pub engine: Option<String>,
    pub language: Option<String>,
    pub length_minutes: Option<i64>,
    /// 外部社区评分（十分制）。
    pub rating: Option<f64>,
    pub cover_url: Option<String>,
    pub fanart_url: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ScrapeSourceError {
    pub source: ScrapeSource,
    pub message: String,
}

#[derive(Default)]
pub struct ScrapeResult {
    pub candidates: Vec<ScrapedMetadata>,
    pub errors: Vec<ScrapeSourceError>,
}

impl ScrapeResult {
    pub fn error_text(&self) -> String {
        self.errors
            .iter()
            .map(|e| format!("{}：{}", e.source.name(), e.message))
            .collect::<Vec<_>>()
            .join("；")
    }
}

/// 刮削源请求错误。
#[derive(Debug)]
pub enum ScrapeError {
    /// 服务端返回了非 2xx 状态码。
    Status(u16),
    Message(String),
}

impl fmt::Display for ScrapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Status(401 | 403) => "访问被拒绝，请检查密钥设置",
            Self::Status(404) => "未找到对应的游戏资料",
            Self::Status(429) => "请求过于频繁，请稍后再试",
            Self::Status(500..=599) => "资料服务暂时不可用，请稍后再试",
            Self::Status(_) => "获取游戏资料失败，请稍后重试",
            Self::Message(msg) => msg,
        })
    }
}

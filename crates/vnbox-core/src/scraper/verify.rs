//! 刮削源访问密钥校验（Bangumi / SteamGridDB）。

use std::time::Duration;

use serde::Deserialize;

use super::hero::STEAMGRIDDB_API_BASE;
use super::util::is_valid_bearer_token;
use crate::net;

const VERIFY_TIMEOUT: Duration = Duration::from_secs(6);

/// 需要访问密钥的刮削服务。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyProvider {
    Bangumi,
    SteamGridDb,
}

impl KeyProvider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bangumi => "Bangumi",
            Self::SteamGridDb => "SteamGridDB",
        }
    }

    /// 申请访问密钥的页面。
    pub fn token_page(self) -> &'static str {
        match self {
            Self::Bangumi => "https://next.bgm.tv/demo/access-token",
            Self::SteamGridDb => "https://www.steamgriddb.com/profile/preferences/api",
        }
    }

    fn verify_url(self) -> String {
        match self {
            Self::Bangumi => "https://api.bgm.tv/v0/me".into(),
            Self::SteamGridDb => format!("{STEAMGRIDDB_API_BASE}/games/steam/440"),
        }
    }
}

/// 密钥校验结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyCheck {
    /// 校验通过；Bangumi 会附带账号昵称。
    Valid(Option<String>),
    /// 服务端拒绝了该密钥。
    Rejected,
    /// 网络失败或服务响应异常，附带面向用户的提示。
    Unavailable(&'static str),
}

#[derive(Deserialize)]
struct BangumiMe {
    username: Option<String>,
    nickname: Option<String>,
}

#[derive(Deserialize)]
struct SteamGridDbResponse {
    #[serde(default)]
    success: bool,
}

/// 调用对应服务的只读接口校验访问密钥。
pub async fn verify_key(provider: KeyProvider, token: &str, proxy: Option<&str>) -> KeyCheck {
    const BAD_RESPONSE: KeyCheck = KeyCheck::Unavailable("服务响应异常，请稍后重试。");
    let token = token.trim();
    if !is_valid_bearer_token(token) {
        return KeyCheck::Rejected;
    }
    let headers = [
        ("Accept", "application/json".to_string()),
        ("Authorization", format!("Bearer {token}")),
    ];
    let Ok(resp) = net::get_text(&provider.verify_url(), &headers, VERIFY_TIMEOUT, proxy).await
    else {
        return KeyCheck::Unavailable("连接失败，请检查网络后重试。");
    };
    match (resp.status, provider) {
        (200..=299, KeyProvider::Bangumi) => KeyCheck::Valid(
            serde_json::from_str::<BangumiMe>(&resp.body)
                .ok()
                .and_then(|u| {
                    [u.nickname, u.username]
                        .into_iter()
                        .flatten()
                        .find(|s| !s.trim().is_empty())
                }),
        ),
        (200..=299, KeyProvider::SteamGridDb) => {
            match serde_json::from_str::<SteamGridDbResponse>(&resp.body) {
                Ok(r) if r.success => KeyCheck::Valid(None),
                _ => BAD_RESPONSE,
            }
        }
        (401 | 403, _) => KeyCheck::Rejected,
        _ => BAD_RESPONSE,
    }
}

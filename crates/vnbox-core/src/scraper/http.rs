use reqwest::header::ACCEPT;
use reqwest::{Client, RequestBuilder};
use serde::de::DeserializeOwned;

use super::types::{ScrapeError, ScrapeOptions};
use crate::net;

impl ScrapeError {
    fn transport(err: &reqwest::Error, opts: &ScrapeOptions) -> Self {
        Self::Message(if err.is_timeout() {
            format!("连接超时（超过 {} 秒）", opts.timeout.as_secs_f64().round())
        } else {
            net::friendly_error(err)
        })
    }
}

/// 按刮削选项（代理 / 超时）发送请求并解析 JSON 响应。
pub(super) async fn fetch_json<T: DeserializeOwned>(
    opts: &ScrapeOptions,
    build: impl FnOnce(&Client) -> RequestBuilder,
) -> Result<T, ScrapeError> {
    let client = net::client(opts.proxy()).map_err(ScrapeError::Message)?;
    let resp = build(&client)
        .header(ACCEPT, "application/json")
        .timeout(opts.timeout)
        .send()
        .await
        .map_err(|e| ScrapeError::transport(&e, opts))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(ScrapeError::Status(status.as_u16()));
    }
    resp.json().await.map_err(|e| {
        if e.is_decode() {
            ScrapeError::Message("获取游戏资料失败，返回内容异常".into())
        } else {
            ScrapeError::transport(&e, opts)
        }
    })
}

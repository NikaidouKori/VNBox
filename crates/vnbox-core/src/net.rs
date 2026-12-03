//! 共享 HTTP 客户端与通用请求辅助：按代理地址缓存 `reqwest::Client`，并将网络错误转换为面向用户的中文提示。

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use reqwest::{Client, Proxy, Url};

const USER_AGENT: &str = "VNBox/0.1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// 获取共享 HTTP 客户端：`proxy` 为空时直连，否则按代理地址缓存独立客户端（未写协议时按 `http://` 处理）。
pub fn client(proxy: Option<&str>) -> Result<Client, String> {
    static CLIENTS: LazyLock<Mutex<HashMap<String, Client>>> = LazyLock::new(Default::default);

    let proxy = proxy.map(str::trim).unwrap_or_default();
    let mut clients = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(client) = clients.get(proxy) {
        return Ok(client.clone());
    }
    let mut builder = Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT);
    if !proxy.is_empty() {
        let url = if proxy.contains("://") {
            proxy.to_string()
        } else {
            format!("http://{proxy}")
        };
        builder = builder.proxy(Proxy::all(&url).map_err(|_| "网络代理设置无效".to_string())?);
    }
    let client = builder.build().map_err(|_| "网络初始化失败".to_string())?;
    clients.insert(proxy.to_string(), client.clone());
    Ok(client)
}

/// 将 `reqwest` 错误转换为面向用户的提示。
pub fn friendly_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "连接超时，请检查网络后重试"
    } else if err.is_connect() {
        "无法连接到服务器，请检查网络或代理设置"
    } else if err.is_decode() || err.is_body() {
        "读取返回内容失败"
    } else if err.is_status() {
        "服务器返回异常，请稍后重试"
    } else {
        "网络连接失败，请稍后重试"
    }
    .into()
}

/// 文本响应（任意状态码）。
pub struct TextResponse {
    pub status: u16,
    pub body: String,
}

/// 发送 GET 请求并读取文本响应；仅在无法建立连接或读取失败时返回 `Err`。
pub async fn get_text(
    url: &str,
    headers: &[(&str, String)],
    timeout: Duration,
    proxy: Option<&str>,
) -> Result<TextResponse, String> {
    let mut req = client(proxy)?.get(url).timeout(timeout);
    for (key, value) in headers {
        req = req.header(*key, value);
    }
    let resp = req.send().await.map_err(|e| friendly_error(&e))?;
    let status = resp.status().as_u16();
    let body = resp.text().await.map_err(|e| friendly_error(&e))?;
    Ok(TextResponse { status, body })
}

/// 下载二进制资源（自动跟随重定向，非 2xx 或空响应视为失败）。
pub async fn get_bytes(
    url: &str,
    timeout: Duration,
    proxy: Option<&str>,
) -> Result<Vec<u8>, String> {
    let bytes = client(proxy)?
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| friendly_error(&e))?
        .bytes()
        .await
        .map_err(|e| friendly_error(&e))?;
    if bytes.is_empty() {
        return Err("未获取到有效内容".into());
    }
    Ok(bytes.to_vec())
}

pub fn is_http_url(raw: &str) -> bool {
    Url::parse(raw.trim()).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

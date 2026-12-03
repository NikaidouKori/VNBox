//! OpenAI 兼容 `chat/completions` 接口：端点配置校验与游戏简介翻译。

use std::fmt;
use std::time::Duration;

use reqwest::RequestBuilder;
use serde_json::{Value, json};

use crate::models::AiModelSettings;
use crate::net;

const TRANSLATE_TIMEOUT: Duration = Duration::from_secs(120);
const TRANSLATION_SYSTEM_PROMPT: &str = "你是一名精通日系视觉小说（Galgame）与二次元文化术语的资深本地化译者。请将输入的日文/英文游戏简介与特征标签准确、自然地译为简体中文，保留角色名、会社名与作品专有名词的通用译法，行文克制凝练，不添加解释性废话。";

/// 校验并规范化后的 LLM 接口配置。
#[derive(Clone)]
pub struct LlmEndpoint {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl fmt::Debug for LlmEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlmEndpoint")
            .field("base_url", &self.base_url)
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("model", &self.model)
            .finish()
    }
}

impl LlmEndpoint {
    /// 从设置构造端点配置；无效时返回面向用户的中文提示。
    pub fn from_settings(ai: &AiModelSettings) -> Result<Self, String> {
        let base_url = ai.base_url.trim().trim_end_matches('/').to_string();
        let model = ai.model.trim().to_string();
        let api_key = ai.api_key.trim().to_string();
        if base_url.is_empty() {
            return Err("请先在「设置 → AI 与模型」中填写服务地址。".into());
        }
        if !net::is_http_url(&base_url) {
            return Err("服务地址格式不正确，请填写完整网址。".into());
        }
        if model.is_empty() {
            return Err("请先在「设置 → AI 与模型」中填写模型名称。".into());
        }
        if ai.provider != "ollama" && api_key.is_empty() {
            return Err("请先在「设置 → AI 与模型」中填写访问密钥。".into());
        }
        Ok(Self {
            base_url,
            api_key: if api_key.is_empty() {
                "ollama".into()
            } else {
                api_key
            },
            model,
        })
    }

    /// 构造携带鉴权与 JSON 请求体的 `chat/completions` 请求。
    pub fn chat_request(&self, body: &Value) -> Result<RequestBuilder, String> {
        Ok(net::client(None)?
            .post(format!("{}/chat/completions", self.base_url))
            .bearer_auth(&self.api_key)
            .json(body))
    }
}

/// 判断给定简介是否满足「自动翻译外文简介」的触发条件：
/// 1. 设置已开启 `auto_translate_summary`；
/// 2. 简介去空白后非空且判定为非中文；
/// 3. LLM 端点配置有效（未配置时静默跳过，避免默认开启时报错打扰用户）。
pub fn should_auto_translate(description: Option<&str>, ai: &AiModelSettings) -> bool {
    if !ai.auto_translate_summary {
        return false;
    }
    let Some(text) = description.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    !crate::util::is_chinese_text(text) && LlmEndpoint::from_settings(ai).is_ok()
}

/// 使用设置中的 LLM 配置翻译游戏简介。
pub async fn translate_description(
    description: &str,
    ai: &AiModelSettings,
    game_title: &str,
) -> Result<String, String> {
    let source = description.trim();
    if source.is_empty() {
        return Err("当前游戏暂无可翻译的简介。".into());
    }
    let endpoint = LlmEndpoint::from_settings(ai)?;
    let user_content = if game_title.trim().is_empty() {
        format!("请翻译以下视觉小说简介：\n{source}")
    } else {
        format!("视觉小说作品名称：{game_title}\n\n请翻译以下视觉小说简介：\n{source}")
    };
    let body = json!({
        "model": endpoint.model,
        "temperature": ai.temperature,
        "messages": [
            { "role": "system", "content": TRANSLATION_SYSTEM_PROMPT },
            { "role": "user", "content": user_content },
        ],
    });
    let resp = endpoint
        .chat_request(&body)?
        .timeout(TRANSLATE_TIMEOUT)
        .send()
        .await
        .map_err(|e| net::friendly_error(&e))?;
    match resp.status().as_u16() {
        200..=299 => {}
        401 | 403 => return Err("访问密钥无效，请在设置中核对后重试。".into()),
        _ => return Err("翻译服务暂时不可用，请稍后重试。".into()),
    }
    let payload = resp
        .json::<Value>()
        .await
        .map_err(|e| net::friendly_error(&e))?;
    payload
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| "未能获取翻译结果，请稍后重试。".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_incomplete_config() {
        let mut ai = AiModelSettings::default();
        assert!(LlmEndpoint::from_settings(&ai).is_err());
        ai.api_key = "sk-test".into();
        assert!(LlmEndpoint::from_settings(&ai).is_ok());
        ai.base_url = "ftp://x".into();
        assert!(LlmEndpoint::from_settings(&ai).is_err());
    }

    #[test]
    fn debug_redacts_api_key() {
        let ai = AiModelSettings {
            api_key: "sk-super-secret-key".into(),
            ..AiModelSettings::default()
        };
        let endpoint = LlmEndpoint::from_settings(&ai).unwrap();
        let debug_str = format!("{endpoint:?}");
        assert!(!debug_str.contains("sk-super-secret-key"));
        assert!(debug_str.contains("[REDACTED]"));
    }

    #[test]
    fn auto_translate_checks_setting_language_and_endpoint() {
        let mut ai = AiModelSettings::default();
        // 默认未配置 api_key，静默跳过
        assert!(!should_auto_translate(
            Some("これは青春と恋愛についてのビジュアルノベルです。"),
            &ai
        ));

        ai.api_key = "sk-test".into();
        assert!(should_auto_translate(
            Some("これは青春と恋愛についてのビジュアルノベルです。"),
            &ai
        ));
        assert!(should_auto_translate(
            Some("A story about youth and love."),
            &ai
        ));
        // 中文或空白简介不触发
        assert!(!should_auto_translate(
            Some("这是一部关于青春与恋爱的视觉小说。"),
            &ai
        ));
        assert!(!should_auto_translate(Some("   "), &ai));
        assert!(!should_auto_translate(None, &ai));

        // 关闭开关不触发
        ai.auto_translate_summary = false;
        assert!(!should_auto_translate(
            Some("A story about youth and love."),
            &ai
        ));
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// 连接探测结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LlmProbeStatus {
    Ok,
    Unauthorized,
    BadResponse,
    Unreachable,
}

/// 通过 `GET {base_url}/models` 探测 AI 服务可用性；配置无效时返回 `Err(面向用户的提示)`，
/// 否则返回 `(模型名, 探测结果)`。
pub async fn probe_endpoint(ai: &AiModelSettings) -> Result<(String, LlmProbeStatus), String> {
    let endpoint = LlmEndpoint::from_settings(ai)?;
    let url = format!("{}/models", endpoint.base_url);
    let headers = [("Authorization", format!("Bearer {}", endpoint.api_key))];
    let status = match net::get_text(&url, &headers, PROBE_TIMEOUT, None).await {
        Err(_) => LlmProbeStatus::Unreachable,
        Ok(resp) => match resp.status {
            200..=299 => LlmProbeStatus::Ok,
            401 | 403 => LlmProbeStatus::Unauthorized,
            _ => LlmProbeStatus::BadResponse,
        },
    };
    Ok((endpoint.model, status))
}

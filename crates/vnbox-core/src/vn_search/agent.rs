//! VNDB 检索 Agent：通过 OpenAI 兼容的流式 `chat/completions` 接口驱动结构化检索工具调用循环。
//!
//! [`run_agent`] 在每次消息变化时通过 `updates` 推送完整的会话消息快照；
//! 调用方直接丢弃（abort）该 future 即可中止生成。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use super::db::{QueryCancelGuard, QueryCancelToken, VnDatabase};
use super::shared_vn_db;
use super::types::{
    GetDetailsParams, SearchCharsParams, SearchEntitiesParams, SearchVnsParams, VnStatsParams,
};
use crate::error::{CoreError, CoreResult, run_blocking};
use crate::llm::LlmEndpoint;
use crate::models::{AiModelSettings, build_search_system_prompt};
use crate::util::{generate_id, null_default};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const STEP_TOTAL_TIMEOUT: Duration = Duration::from_secs(300);
const UI_FLUSH_INTERVAL: Duration = Duration::from_millis(32);
const MAX_TOOL_CALLS_PER_STEP: usize = 32;
const MAX_STEP_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_STEPS_PROMPT: &str = "已达到工具调用步数上限，请不要再调用任何工具，直接根据目前已查询到的数据库结果给出尽量完整的回答，并简要说明尚未查完的部分（如有）。";

static TOOLS_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    json!([
        {
            "type": "function",
            "function": {
                "name": "search_entities",
                "description": "Fuzzy/hybrid search VNDB entities (vn, char, tag, trait, staff, producer) by English, Romaji, or Japanese/Chinese name to resolve their entity_type and integer id, primary names, popularity scores, and short hints (vn: year/rating/votes; char: top appearances). Always call this first to obtain exact integer IDs before filtering.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Entity name or partial fragment (English preferred for tags/traits; English, Romaji, or Japanese for titles/chars/staff/producers)."
                        },
                        "entity_type": {
                            "type": "string",
                            "enum": ["vn", "char", "tag", "trait", "staff", "producer"],
                            "description": "Optional entity type filter. Strongly recommended when the target type is known."
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Maximum candidates to return (default 8, max 30)."
                        }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_vns",
                "description": "Filter and rank visual novels by tags (with automatic parent->child hierarchy expansion), producers, staff/roles, voice actors, character traits, rating, vote count, length, language, release year, and content flags.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "include_tags": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Tag IDs that the VN must ALL match (AND, automatically includes descendant tags)."
                        },
                        "any_tags": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Tag IDs where matching AT LEAST ONE is required (OR)."
                        },
                        "exclude_tags": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Tag IDs to exclude (automatically excludes descendant tags)."
                        },
                        "producer_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Producer IDs (matches any of them)."
                        },
                        "exclude_producer_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Producer IDs to exclude."
                        },
                        "staff_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Staff IDs who must ALL have worked on the VN."
                        },
                        "staff_role": {
                            "type": "string",
                            "description": "Optional staff role filter paired with staff_ids (e.g. scenario, art, chardesign, music, songs, director)."
                        },
                        "va_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Voice actor (staff) IDs who must ALL voice a character in the VN."
                        },
                        "char_trait_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Require at least one character in the VN to have ALL these trait IDs (AND, with descendant expansion)."
                        },
                        "char_sex": {
                            "type": "string",
                            "enum": ["f", "m", "b", "n"],
                            "description": "Optional sex filter paired with char_trait_ids."
                        },
                        "char_role": {
                            "type": "string",
                            "enum": ["main", "primary", "side", "appears"],
                            "description": "Optional character role filter paired with char_trait_ids."
                        },
                        "min_rating": {
                            "type": "integer",
                            "description": "Minimum VNDB rating on 100-1000 scale (e.g. 800 = 8.0)."
                        },
                        "max_rating": {
                            "type": "integer",
                            "description": "Maximum VNDB rating on 100-1000 scale."
                        },
                        "min_votecount": {
                            "type": "integer",
                            "description": "Minimum number of votes."
                        },
                        "lengths": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Allowed length codes: 1 (<2h), 2 (2-10h), 3 (10-30h), 4 (30-50h), 5 (>50h)."
                        },
                        "devstatus": {
                            "type": "integer",
                            "description": "0=finished, 1=in development, 2=cancelled."
                        },
                        "olang": {
                            "type": "string",
                            "description": "Original language code (e.g. ja, en, zh-Hans)."
                        },
                        "min_year": {
                            "type": "integer",
                            "description": "Earliest release year (inclusive, e.g. 2015)."
                        },
                        "max_year": {
                            "type": "integer",
                            "description": "Latest release year (inclusive, e.g. 2025)."
                        },
                        "has_ero": { "type": "boolean" },
                        "is_uncensored": { "type": "boolean" },
                        "sort_by": {
                            "type": "string",
                            "enum": ["score", "rating", "votecount", "release_date_desc", "release_date_asc"],
                            "description": "Result ordering (default score)."
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Number of items to return (default 15, max 50)."
                        },
                        "offset": {
                            "type": "integer",
                            "description": "Pagination offset (default 0)."
                        }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_chars",
                "description": "Filter and rank characters by traits (with automatic parent->child hierarchy expansion), appearing VNs, voice actors, role, sex/gender, and minimum VN rating.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "include_traits": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Trait IDs that the character must ALL match (AND, with descendant expansion)."
                        },
                        "any_traits": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Trait IDs where matching AT LEAST ONE is required (OR)."
                        },
                        "exclude_traits": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Trait IDs to exclude."
                        },
                        "vn_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Restrict to characters appearing in any of these VN IDs."
                        },
                        "va_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Restrict to characters voiced by any of these VA (staff) IDs."
                        },
                        "role": {
                            "type": "string",
                            "enum": ["main", "primary", "side", "appears"]
                        },
                        "sex": {
                            "type": "string",
                            "enum": ["f", "m", "b", "n"]
                        },
                        "gender": {
                            "type": "string",
                            "enum": ["f", "m", "o", "a"]
                        },
                        "min_vn_rating": {
                            "type": "integer",
                            "description": "Require appearing in a VN with rating >= this value (100-1000 scale)."
                        },
                        "sort_by": {
                            "type": "string",
                            "enum": ["score", "id"],
                            "description": "Result ordering (default score)."
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Number of items to return (default 15, max 50)."
                        },
                        "offset": {
                            "type": "integer",
                            "description": "Pagination offset (default 0)."
                        }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_vn_details",
                "description": "Fetch full structured metadata for up to 10 VN IDs: aliases, producers, top direct tags, key staff with roles, and characters with voice actors.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "VN integer IDs (max 10)."
                        }
                    },
                    "required": ["ids"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_char_details",
                "description": "Fetch full structured metadata for up to 15 character IDs: aliases, sex/gender, all direct traits, appearing VNs (with role/rating/date), and voice actors.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Character integer IDs (max 15)."
                        }
                    },
                    "required": ["ids"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "vn_stats",
                "description": "Aggregate matched visual novels (accepts the same filter fields as search_vns) grouped by producer, tag, staff, year, olang, or length, returning counts and average ratings.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "group_by": {
                            "type": "string",
                            "enum": ["producer", "tag", "staff", "year", "olang", "length"],
                            "description": "Dimension to group by."
                        },
                        "include_tags": { "type": "array", "items": { "type": "integer" } },
                        "any_tags": { "type": "array", "items": { "type": "integer" } },
                        "exclude_tags": { "type": "array", "items": { "type": "integer" } },
                        "producer_ids": { "type": "array", "items": { "type": "integer" } },
                        "staff_ids": { "type": "array", "items": { "type": "integer" } },
                        "staff_role": { "type": "string" },
                        "va_ids": { "type": "array", "items": { "type": "integer" } },
                        "char_trait_ids": { "type": "array", "items": { "type": "integer" } },
                        "min_rating": { "type": "integer" },
                        "max_rating": { "type": "integer" },
                        "min_votecount": { "type": "integer" },
                        "lengths": { "type": "array", "items": { "type": "integer" } },
                        "devstatus": { "type": "integer" },
                        "olang": { "type": "string" },
                        "min_year": { "type": "integer" },
                        "max_year": { "type": "integer" },
                        "has_ero": { "type": "boolean" },
                        "limit": {
                            "type": "integer",
                            "description": "Max buckets to return (default 15, max 50)."
                        }
                    },
                    "required": ["group_by"]
                }
            }
        }
    ])
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolCallStatus {
    Calling,
    Success,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallInfo {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub status: ToolCallStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ToolCallInfo {
    fn calling(id: String) -> Self {
        Self {
            id,
            name: String::new(),
            arguments: String::new(),
            status: ToolCallStatus::Calling,
            result: None,
            error: None,
        }
    }

    fn finish(&mut self, outcome: Result<String, String>) {
        (self.status, self.result, self.error) = match outcome {
            Ok(result) => (ToolCallStatus::Success, Some(result), None),
            Err(err) => (ToolCallStatus::Failed, None, Some(err)),
        };
    }

    /// 回传给模型的工具输出。
    fn output(&self) -> String {
        match &self.error {
            Some(err) => format!("Error: {err}"),
            None => self.result.clone().unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub role: ChatRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    pub timestamp: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallInfo>,
}

impl ChatMessage {
    pub fn new(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            id: generate_id("msg"),
            role,
            content: content.into(),
            reasoning_content: None,
            timestamp: Utc::now().timestamp_millis(),
            tool_calls: Vec::new(),
        }
    }
}

/// 将所有仍处于「调用中」的工具调用标记为失败；返回是否有改动。
pub fn interrupt_tool_calls(messages: &mut [ChatMessage], reason: &str) -> bool {
    let mut changed = false;
    for tc in messages.iter_mut().flat_map(|m| &mut m.tool_calls) {
        if tc.status == ToolCallStatus::Calling {
            tc.status = ToolCallStatus::Failed;
            tc.error = Some(reason.to_string());
            changed = true;
        }
    }
    changed
}

/// 确保回放给模型的历史 `function.arguments` 为合法 JSON 对象字符串，
/// 避免生成中途被中断留下的半截 JSON 导致后续请求永久 HTTP 400。
fn normalize_tool_arguments(raw: &str) -> &str {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && serde_json::from_str::<Value>(trimmed).is_ok_and(|v| v.is_object()) {
        trimmed
    } else {
        "{}"
    }
}

/// 将一条会话消息转换为 API 消息（带工具调用的助手消息会附带对应的 `tool` 输出）。
fn append_api_messages(api: &mut Vec<Value>, msg: &ChatMessage) {
    match msg.role {
        ChatRole::User => api.push(json!({ "role": "user", "content": msg.content })),
        ChatRole::Assistant if msg.tool_calls.is_empty() => {
            api.push(json!({ "role": "assistant", "content": msg.content }));
        }
        ChatRole::Assistant => {
            let valid_calls: Vec<&ToolCallInfo> = msg
                .tool_calls
                .iter()
                .filter(|tc| !tc.name.trim().is_empty())
                .collect();
            if valid_calls.is_empty() {
                if !msg.content.is_empty() {
                    api.push(json!({ "role": "assistant", "content": msg.content }));
                }
                return;
            }
            let mut assistant = json!({
                "role": "assistant",
                "content": Some(&msg.content).filter(|c| !c.is_empty()),
                "tool_calls": valid_calls.iter().map(|tc| json!({
                    "id": tc.id,
                    "type": "function",
                    "function": {
                        "name": tc.name,
                        "arguments": normalize_tool_arguments(&tc.arguments),
                    },
                })).collect::<Vec<_>>(),
            });
            if let Some(reasoning) = msg.reasoning_content.as_ref().filter(|r| !r.is_empty()) {
                assistant["reasoning_content"] = reasoning.as_str().into();
            }
            api.push(assistant);
            api.extend(valid_calls.iter().map(|tc| {
                let output = tc.output();
                let content = if output.is_empty() && tc.status == ToolCallStatus::Calling {
                    "Error: 工具调用已中断".to_string()
                } else {
                    output
                };
                json!({ "role": "tool", "tool_call_id": tc.id, "content": content })
            }));
        }
    }
}

async fn dispatch_tool_call(db: Arc<VnDatabase>, name: &str, raw_args: &str) -> CoreResult<String> {
    let raw_args = Some(raw_args.trim())
        .filter(|a| !a.is_empty())
        .unwrap_or("{}");
    let invalid = |e: serde_json::Error| CoreError::from(format!("工具参数格式错误：{e}"));
    match name {
        "search_entities" => {
            let params: SearchEntitiesParams = serde_json::from_str(raw_args).map_err(invalid)?;
            let token = QueryCancelToken::new();
            let mut guard = QueryCancelGuard::new(Arc::clone(&token));
            let items = run_blocking(move || db.search_entities_cancellable(&params, Some(&token)))
                .await??;
            guard.disarm();
            Ok(serde_json::to_string(&items)?)
        }
        "search_vns" => {
            let params: SearchVnsParams = serde_json::from_str(raw_args).map_err(invalid)?;
            let token = QueryCancelToken::new();
            let mut guard = QueryCancelGuard::new(Arc::clone(&token));
            let res =
                run_blocking(move || db.search_vns_cancellable(&params, Some(&token))).await??;
            guard.disarm();
            Ok(serde_json::to_string(&res)?)
        }
        "search_chars" => {
            let params: SearchCharsParams = serde_json::from_str(raw_args).map_err(invalid)?;
            let token = QueryCancelToken::new();
            let mut guard = QueryCancelGuard::new(Arc::clone(&token));
            let res =
                run_blocking(move || db.search_chars_cancellable(&params, Some(&token))).await??;
            guard.disarm();
            Ok(serde_json::to_string(&res)?)
        }
        "get_vn_details" => {
            let params: GetDetailsParams = serde_json::from_str(raw_args).map_err(invalid)?;
            let res = run_blocking(move || db.get_vn_details(&params.ids)).await??;
            Ok(serde_json::to_string(&res)?)
        }
        "get_char_details" => {
            let params: GetDetailsParams = serde_json::from_str(raw_args).map_err(invalid)?;
            let res = run_blocking(move || db.get_char_details(&params.ids)).await??;
            Ok(serde_json::to_string(&res)?)
        }
        "vn_stats" => {
            let params: VnStatsParams = serde_json::from_str(raw_args).map_err(invalid)?;
            let token = QueryCancelToken::new();
            let mut guard = QueryCancelGuard::new(Arc::clone(&token));
            let res =
                run_blocking(move || db.vn_stats_cancellable(&params, Some(&token))).await??;
            guard.disarm();
            Ok(serde_json::to_string(&res)?)
        }
        other => Err(format!("未知工具：{other}").into()),
    }
}

// ---------------------------------------------------------------------------
// 流式响应解析
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CompletionChunk {
    #[serde(default, deserialize_with = "null_default")]
    choices: Vec<Choice>,
    #[serde(default)]
    error: Option<Value>,
}

fn format_embedded_error(err: &Value) -> Option<String> {
    if err.is_null() {
        return None;
    }
    let msg = err
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| err.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let detail = match msg {
        Some(m) => m.to_string(),
        None => err.to_string().chars().take(160).collect(),
    };
    Some(format!("模型服务返回错误：{detail}"))
}

#[derive(Deserialize)]
struct Choice {
    /// 流式增量。
    delta: Option<Delta>,
    /// 非流式完整消息（部分兼容网关即使请求 `stream` 也会一次性返回）。
    message: Option<Delta>,
}

#[derive(Deserialize, Default)]
struct Delta {
    content: Option<String>,
    reasoning_content: Option<String>,
    reasoning: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    tool_calls: Vec<ToolCallDelta>,
}

#[derive(Deserialize)]
struct ToolCallDelta {
    index: Option<usize>,
    id: Option<String>,
    function: Option<FunctionDelta>,
}

#[derive(Deserialize)]
struct FunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

/// 单步模型输出的累积状态。
struct StepOutput {
    msg: ChatMessage,
    tool_calls: BTreeMap<usize, ToolCallInfo>,
    total_bytes: usize,
}

impl StepOutput {
    fn new() -> Self {
        Self {
            msg: ChatMessage::new(ChatRole::Assistant, ""),
            tool_calls: BTreeMap::new(),
            total_bytes: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.msg.content.is_empty()
            && self.msg.reasoning_content.is_none()
            && self.tool_calls.is_empty()
    }

    fn exceeded_limit(&self) -> bool {
        self.total_bytes > MAX_STEP_OUTPUT_BYTES
    }

    /// 合并一个响应块；返回是否有新内容。
    fn apply(&mut self, chunk: CompletionChunk) -> bool {
        let Some(delta) = chunk
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.delta.or(c.message))
        else {
            return false;
        };
        let mut touched = false;
        if let Some(r) = delta
            .reasoning_content
            .or(delta.reasoning)
            .filter(|r| !r.is_empty())
        {
            self.total_bytes = self.total_bytes.saturating_add(r.len());
            if !self.exceeded_limit() {
                self.msg
                    .reasoning_content
                    .get_or_insert_default()
                    .push_str(&r);
            }
            touched = true;
        }
        if let Some(c) = delta.content.filter(|c| !c.is_empty()) {
            self.total_bytes = self.total_bytes.saturating_add(c.len());
            if !self.exceeded_limit() {
                self.msg.content.push_str(&c);
            }
            touched = true;
        }
        for (pos, tc) in delta.tool_calls.into_iter().enumerate() {
            let idx = match tc.index {
                Some(idx) => idx,
                None => {
                    if let Some(id) = tc.id.as_deref().filter(|id| !id.is_empty()) {
                        if let Some((&existing_idx, _)) = self
                            .tool_calls
                            .iter()
                            .find(|(_, existing)| existing.id == id)
                        {
                            existing_idx
                        } else if self.tool_calls.contains_key(&pos) {
                            (0..)
                                .find(|i| !self.tool_calls.contains_key(i))
                                .expect("free tool call slot exists")
                        } else {
                            pos
                        }
                    } else {
                        pos
                    }
                }
            };
            if !self.tool_calls.contains_key(&idx)
                && self.tool_calls.len() >= MAX_TOOL_CALLS_PER_STEP
            {
                continue;
            }
            let entry = self
                .tool_calls
                .entry(idx)
                .or_insert_with(|| ToolCallInfo::calling(generate_id("tc")));
            if let Some(id) = tc.id.filter(|id| !id.is_empty() && *id != entry.id) {
                self.total_bytes = self.total_bytes.saturating_add(id.len());
                if self.total_bytes <= MAX_STEP_OUTPUT_BYTES {
                    entry.id = id;
                }
            }
            if let Some(func) = tc.function {
                let name = func.name.as_deref().unwrap_or_default();
                let args = func.arguments.as_deref().unwrap_or_default();
                self.total_bytes = self
                    .total_bytes
                    .saturating_add(name.len())
                    .saturating_add(args.len());
                if self.total_bytes <= MAX_STEP_OUTPUT_BYTES {
                    entry.name.push_str(name);
                    entry.arguments.push_str(args);
                }
            }
            touched = true;
        }
        touched
    }

    fn snapshot(&self) -> ChatMessage {
        ChatMessage {
            tool_calls: self.tool_calls.values().cloned().collect(),
            ..self.msg.clone()
        }
    }
}

// ---------------------------------------------------------------------------
// Agent 循环
// ---------------------------------------------------------------------------

struct AgentRun {
    endpoint: LlmEndpoint,
    messages: Vec<ChatMessage>,
    api_messages: Vec<Value>,
    updates: UnboundedSender<Vec<ChatMessage>>,
}

impl AgentRun {
    fn publish(&self) {
        let _ = self.updates.send(self.messages.clone());
    }

    fn upsert(&mut self, msg: ChatMessage) {
        match self.messages.iter_mut().find(|m| m.id == msg.id) {
            Some(slot) => *slot = msg,
            None => self.messages.push(msg),
        }
        self.publish();
    }

    /// 请求一步模型输出并实时推送到会话中。
    async fn step(&mut self, allow_tools: bool) -> Result<ChatMessage, String> {
        let mut body = json!({
            "model": self.endpoint.model,
            "messages": self.api_messages,
            "stream": true,
        });
        if allow_tools {
            body["tools"] = TOOLS_SCHEMA.clone();
            body["tool_choice"] = "auto".into();
        }
        let resp = tokio::time::timeout(REQUEST_TIMEOUT, self.endpoint.chat_request(&body)?.send())
            .await
            .map_err(|_| "连接超时，请检查网络或服务地址。".to_string())?
            .map_err(|e| {
                if e.is_timeout() {
                    "连接超时，请检查网络或服务地址。".to_string()
                } else {
                    format!("无法连接到模型服务：{e}")
                }
            })?;
        let status = resp.status();
        if !status.is_success() {
            let body = tokio::time::timeout(REQUEST_TIMEOUT, resp.text())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            return Err(describe_api_error(status.as_u16(), &body));
        }
        let is_json = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("json"));

        let mut out = StepOutput::new();
        if is_json {
            let text = tokio::time::timeout(REQUEST_TIMEOUT, resp.text())
                .await
                .map_err(|_| "模型响应超时，请稍后重试。".to_string())?
                .map_err(|e| format!("读取模型响应失败：{e}"))?;
            let chunk: CompletionChunk = serde_json::from_str(&text)
                .map_err(|_| "模型返回内容格式异常，请稍后重试。".to_string())?;
            if let Some(err) = chunk.error.as_ref().and_then(format_embedded_error) {
                return Err(err);
            }
            out.apply(chunk);
            if out.exceeded_limit() {
                return Err("模型单步输出超出上限，已自动中止。".into());
            }
        } else {
            let mut events = resp.bytes_stream().eventsource();
            let step_start = Instant::now();
            let mut last_flush = Instant::now();
            loop {
                let remaining = STEP_TOTAL_TIMEOUT.saturating_sub(step_start.elapsed());
                if remaining.is_zero() {
                    return Err("单步模型响应总耗时过长，已自动中止。".into());
                }
                let wait = STREAM_IDLE_TIMEOUT.min(remaining);
                let event = match tokio::time::timeout(wait, events.next()).await {
                    Err(_) => {
                        return Err(if remaining <= STREAM_IDLE_TIMEOUT {
                            "单步模型响应总耗时过长，已自动中止。".into()
                        } else {
                            "模型响应超时，请稍后重试。".into()
                        });
                    }
                    Ok(None) => break,
                    Ok(Some(Err(e))) => return Err(format!("流式传输中断：{e}")),
                    Ok(Some(Ok(event))) => event,
                };
                if event.data.trim() == "[DONE]" {
                    break;
                }
                let Ok(chunk) = serde_json::from_str::<CompletionChunk>(&event.data) else {
                    continue;
                };
                if let Some(err) = chunk.error.as_ref().and_then(format_embedded_error) {
                    return Err(err);
                }
                let touched = out.apply(chunk);
                if out.exceeded_limit() {
                    return Err("模型单步输出超出上限，已自动中止。".into());
                }
                if touched && last_flush.elapsed() >= UI_FLUSH_INTERVAL {
                    last_flush = Instant::now();
                    self.upsert(out.snapshot());
                }
            }
        }
        if out.is_empty() {
            return Err("模型未返回任何内容，请稍后重试。".into());
        }
        let msg = out.snapshot();
        self.upsert(msg.clone());
        Ok(msg)
    }

    /// 并发执行本步的全部工具调用，每完成一个即推送进度，最后将结果追加到 API 上下文。
    /// 返回是否向模型上下文推进了有效工具调用结果。
    async fn run_tools(&mut self, mut msg: ChatMessage, resource_dir: Option<PathBuf>) -> bool {
        let db = shared_vn_db(resource_dir).await;
        let mut pending: FuturesUnordered<_> = msg
            .tool_calls
            .iter()
            .enumerate()
            .map(|(idx, tc)| {
                let (db, name, args) = (db.clone(), tc.name.clone(), tc.arguments.clone());
                async move {
                    let outcome = match db {
                        Ok(db) => dispatch_tool_call(db, &name, &args).await,
                        Err(err) => Err(err),
                    };
                    (idx, outcome.map_err(CoreError::into_message))
                }
            })
            .collect();
        while let Some((idx, outcome)) = pending.next().await {
            msg.tool_calls[idx].finish(outcome);
            self.upsert(msg.clone());
        }
        let has_valid_calls = msg.tool_calls.iter().any(|tc| !tc.name.trim().is_empty());
        append_api_messages(&mut self.api_messages, &msg);
        has_valid_calls
    }

    fn fail(mut self, content: String) {
        interrupt_tool_calls(&mut self.messages, "生成已中断");
        self.messages
            .push(ChatMessage::new(ChatRole::Assistant, content));
        self.publish();
    }
}

fn describe_api_error(status: u16, body: &str) -> String {
    let message = serde_json::from_str::<Value>(body).ok().and_then(|v| {
        let msg = v
            .pointer("/error/message")
            .or_else(|| v.get("message"))?
            .as_str()?
            .trim();
        (!msg.is_empty()).then(|| msg.to_string())
    });
    if let Some(msg) = message {
        return format!("HTTP {status}：{msg}");
    }
    match status {
        401 | 403 => {
            "访问密钥无效或无权限（HTTP 401/403），请在「设置 → AI 与模型」中核对。".into()
        }
        404 => "接口地址或模型不存在（HTTP 404），请检查服务地址与模型名称。".into(),
        429 => "请求过于频繁或额度不足（HTTP 429），请稍后重试。".into(),
        _ => {
            let snippet: String = body.trim().chars().take(160).collect();
            if snippet.is_empty() {
                format!("服务返回异常状态码（HTTP {status}）")
            } else {
                format!("HTTP {status}：{snippet}")
            }
        }
    }
}

/// 在后台执行完整的检索 Agent 循环：每步流式获取模型输出，执行工具调用并回填结果，
/// 直至模型给出最终回答或达到步数上限（此时追加一次禁用工具的总结请求）。
pub async fn run_agent(
    history: Vec<ChatMessage>,
    ai: AiModelSettings,
    resource_dir: Option<PathBuf>,
    updates: UnboundedSender<Vec<ChatMessage>>,
) {
    let endpoint = match LlmEndpoint::from_settings(&ai) {
        Ok(endpoint) => endpoint,
        Err(err) => {
            let mut messages = history;
            messages.push(ChatMessage::new(
                ChatRole::Assistant,
                format!("**配置有误**：{err}"),
            ));
            let _ = updates.send(messages);
            return;
        }
    };
    let mut api_messages = vec![json!({
        "role": "system",
        "content": build_search_system_prompt(&ai.search_persona_prompt),
    })];
    for msg in &history {
        append_api_messages(&mut api_messages, msg);
    }
    let mut run = AgentRun {
        endpoint,
        messages: history,
        api_messages,
        updates,
    };

    let max_steps = ai.search_max_steps.clamp(1, 10);
    for _ in 0..max_steps {
        match run.step(true).await {
            Ok(msg) if msg.tool_calls.is_empty() => return,
            Ok(msg) => {
                if !run.run_tools(msg, resource_dir.clone()).await {
                    return run.fail("**运行出错**：模型返回了无效的工具调用，已自动中止。".into());
                }
            }
            Err(err) => {
                return run.fail(format!(
                    "**运行出错**：{err}\n\n请检查「设置 → AI 与模型」中的服务地址、访问密钥或模型名称是否正确。"
                ));
            }
        }
    }

    run.api_messages
        .push(json!({ "role": "user", "content": MAX_STEPS_PROMPT }));
    if let Err(err) = run.step(false).await {
        run.fail(format!(
            "**已达到最大迭代步数（{max_steps} 步）**，且总结阶段失败：{err}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(value: Value) -> CompletionChunk {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn accumulates_streamed_deltas_and_tool_calls() {
        let mut out = StepOutput::new();
        assert!(out.apply(chunk(
            json!({ "choices": [{ "delta": { "reasoning_content": "想" } }] })
        )));
        assert!(out.apply(chunk(
            json!({ "choices": [{ "delta": { "content": "你", "tool_calls": null } }] })
        )));
        assert!(
            out.apply(chunk(json!({ "choices": [{ "delta": { "tool_calls": [
            { "index": 0, "id": "call_1", "function": { "name": "query", "arguments": "{\"sql\"" } }
        ] } }] })))
        );
        assert!(
            out.apply(chunk(json!({ "choices": [{ "delta": { "tool_calls": [
            { "index": 0, "function": { "arguments": ":\"SELECT 1\"}" } }
        ] } }] })))
        );
        assert!(!out.apply(chunk(json!({ "choices": [] }))));

        let msg = out.snapshot();
        assert_eq!(msg.content, "你");
        assert_eq!(msg.reasoning_content.as_deref(), Some("想"));
        assert_eq!(msg.tool_calls.len(), 1);
        assert_eq!(msg.tool_calls[0].id, "call_1");
        assert_eq!(msg.tool_calls[0].arguments, "{\"sql\":\"SELECT 1\"}");
    }

    #[test]
    fn accepts_non_streaming_message() {
        let mut out = StepOutput::new();
        out.apply(chunk(json!({ "choices": [{ "message": {
            "content": null,
            "reasoning": "r",
            "tool_calls": [
                { "id": "a", "function": { "name": "search_entities", "arguments": "{}" } },
                { "id": "b", "function": { "name": "query", "arguments": "{}" } }
            ]
        } }] })));
        let msg = out.snapshot();
        assert_eq!(msg.reasoning_content.as_deref(), Some("r"));
        assert_eq!(
            msg.tool_calls
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn builds_api_messages_with_tool_outputs() {
        let mut msg = ChatMessage::new(ChatRole::Assistant, "");
        let mut ok = ToolCallInfo::calling("t1".into());
        ok.name = "query".into();
        ok.finish(Ok("[]".into()));
        let mut failed = ToolCallInfo::calling("t2".into());
        failed.name = "search_entities".into();
        failed.finish(Err("boom".into()));
        let broken = ToolCallInfo::calling("t3".into());
        msg.tool_calls = vec![ok, failed, broken];

        let mut api = Vec::new();
        append_api_messages(&mut api, &ChatMessage::new(ChatRole::User, "hi"));
        append_api_messages(&mut api, &msg);
        assert_eq!(api.len(), 4);
        assert_eq!(api[1]["content"], Value::Null);
        assert_eq!(api[1]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(api[1]["tool_calls"][1]["id"], "t2");
        assert_eq!(api[2]["content"], "[]");
        assert_eq!(api[3]["content"], "Error: boom");
    }

    #[test]
    fn handles_extreme_tool_call_index_and_caps_count() {
        let mut out = StepOutput::new();
        assert!(
            out.apply(chunk(json!({ "choices": [{ "delta": { "tool_calls": [
                { "index": usize::MAX, "id": "max_call", "function": { "name": "query", "arguments": "{}" } }
            ] } }] })))
        );
        for i in 0..(MAX_TOOL_CALLS_PER_STEP + 5) {
            out.apply(chunk(json!({ "choices": [{ "delta": { "tool_calls": [
                { "index": i, "id": format!("call_{i}"), "function": { "name": "query", "arguments": "{}" } }
            ] } }] })));
        }
        let msg = out.snapshot();
        assert_eq!(msg.tool_calls.len(), MAX_TOOL_CALLS_PER_STEP);
        assert!(msg.tool_calls.iter().any(|tc| tc.id == "max_call"));
    }

    #[test]
    fn detects_step_output_byte_limit() {
        let mut out = StepOutput::new();
        let big = "a".repeat(MAX_STEP_OUTPUT_BYTES + 1);
        out.apply(chunk(
            json!({ "choices": [{ "delta": { "content": big } }] }),
        ));
        assert!(out.exceeded_limit());
        assert!(out.snapshot().content.is_empty());
    }

    #[test]
    fn describes_api_errors() {
        assert_eq!(
            describe_api_error(400, r#"{"error":{"message":" bad model "}}"#),
            "HTTP 400：bad model"
        );
        assert!(describe_api_error(401, "").contains("401/403"));
        assert_eq!(
            describe_api_error(502, ""),
            "服务返回异常状态码（HTTP 502）"
        );
    }

    #[test]
    fn preserves_distinct_indexless_streamed_tool_calls() {
        let mut out = StepOutput::new();
        out.apply(chunk(json!({ "choices": [{ "delta": { "tool_calls": [
            { "id": "call_a", "function": { "name": "search_entities", "arguments": "{\"query\":\"A\"}" } }
        ] } }] })));
        out.apply(chunk(json!({ "choices": [{ "delta": { "tool_calls": [
            { "id": "call_b", "function": { "name": "query", "arguments": "{\"sql\":\"SELECT 1\"}" } }
        ] } }] })));
        out.apply(chunk(json!({ "choices": [{ "delta": { "tool_calls": [
            { "id": "call_a", "function": { "arguments": "" } }
        ] } }] })));

        let msg = out.snapshot();
        assert_eq!(msg.tool_calls.len(), 2);
        assert_eq!(msg.tool_calls[0].id, "call_a");
        assert_eq!(msg.tool_calls[0].name, "search_entities");
        assert_eq!(msg.tool_calls[0].arguments, "{\"query\":\"A\"}");
        assert_eq!(msg.tool_calls[1].id, "call_b");
        assert_eq!(msg.tool_calls[1].name, "query");
        assert_eq!(msg.tool_calls[1].arguments, "{\"sql\":\"SELECT 1\"}");
    }

    #[test]
    fn sanitizes_truncated_tool_arguments_in_history() {
        let mut msg = ChatMessage::new(ChatRole::Assistant, "");
        let mut truncated = ToolCallInfo::calling("t1".into());
        truncated.name = "query".into();
        truncated.arguments = "{\"sql\":\"SEL".into();
        truncated.finish(Err("已中止".into()));
        msg.tool_calls = vec![truncated];

        let mut api = Vec::new();
        append_api_messages(&mut api, &msg);
        assert_eq!(api[0]["tool_calls"][0]["function"]["arguments"], "{}");
    }

    #[test]
    fn extracts_embedded_stream_errors() {
        let parsed: CompletionChunk =
            serde_json::from_value(json!({ "error": { "message": "quota exceeded" } })).unwrap();
        assert_eq!(
            parsed
                .error
                .as_ref()
                .and_then(format_embedded_error)
                .as_deref(),
            Some("模型服务返回错误：quota exceeded")
        );
        let null_err: CompletionChunk =
            serde_json::from_value(json!({ "error": null, "choices": [] })).unwrap();
        assert_eq!(
            null_err.error.as_ref().and_then(format_embedded_error),
            None
        );
    }
}

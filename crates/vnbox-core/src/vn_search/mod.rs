//! 基于本地只读 VNDB 紧凑二进制索引（`vndb/vndb.vnidx`，纯 Rust 倒排索引引擎，支持运行时在线下载/更新）的 AI 检索助手。

pub mod agent;
pub mod dataset;
pub mod db;
mod index;
mod persist;
pub mod session;
pub mod types;

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use tokio::sync::RwLock;

pub use self::agent::{
    ChatMessage, ChatRole, ToolCallInfo, ToolCallStatus, interrupt_tool_calls, run_agent,
};
pub use self::db::VnDatabase;
pub use self::persist::SessionPersister;
pub use self::session::{ChatSession, SESSIONS_FILE, SessionList};
use crate::error::{CoreResult, run_blocking};

static SHARED_DB: LazyLock<RwLock<Option<Arc<VnDatabase>>>> = LazyLock::new(|| RwLock::new(None));

/// 懒加载并缓存全局只读 [`VnDatabase`]（纯 Rust 内存倒排索引，天然支持无锁并发读取）。
pub async fn shared_vn_db(resource_dir: Option<PathBuf>) -> CoreResult<Arc<VnDatabase>> {
    if let Some(db) = SHARED_DB.read().await.as_ref() {
        return Ok(Arc::clone(db));
    }

    let mut guard = SHARED_DB.write().await;
    if let Some(db) = guard.as_ref() {
        return Ok(Arc::clone(db));
    }

    let db = run_blocking(move || {
        let dir = db::resolve_data_dir(resource_dir.as_deref())
            .ok_or("尚未下载 VNDB 检索数据库，请先在「设置 → AI 与模型」或助手页面下载")?;
        VnDatabase::open(dir).map(Arc::new)
    })
    .await??;

    *guard = Some(Arc::clone(&db));
    Ok(db)
}

/// 释放全局缓存的 [`VnDatabase`] 实例，便于数据库文件替换后重新加载最新版本。
pub async fn reset_shared_vn_db() {
    let old = SHARED_DB.write().await.take();
    if let Some(db) = old {
        let _ = run_blocking(move || drop(db)).await;
    }
}

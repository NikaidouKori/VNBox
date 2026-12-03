use std::fmt::Display;

use serde::{Serialize, Serializer};

/// 核心层统一错误：保留简洁的字符串表示，便于直接展示或序列化到前端。
#[derive(Debug, Clone)]
pub struct CoreError(String);

pub type CoreResult<T> = Result<T, CoreError>;

impl CoreError {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_message(self) -> String {
        self.0
    }
}

impl<E: Display> From<E> for CoreError {
    fn from(err: E) -> Self {
        Self(err.to_string())
    }
}

impl Serialize for CoreError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// 在 Tokio 阻塞线程池中执行同步任务（文件系统 / 子进程 / ONNX 推理等）。
pub async fn run_blocking<T, F>(task: F) -> CoreResult<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|e| CoreError(format!("后台任务异常中断: {e}")))
}

use std::fmt;

/// 解压模块错误类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractError {
    SevenZipNotFound(String),
    SourceNotFound(String),
    InvalidArchive(String),
    UnsupportedFormat(String),
    MissingVolume(String),
    WrongPassword,
    CorruptedArchive(String),
    Io(String),
    SevenZipFailed {
        exit_code: Option<i32>,
        message: String,
    },
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SevenZipNotFound(msg) => write!(f, "未找到 7z 工具: {msg}"),
            Self::SourceNotFound(path) => write!(f, "源文件不存在: {path}"),
            Self::InvalidArchive(msg) => write!(f, "无效的压缩包: {msg}"),
            Self::UnsupportedFormat(msg) => write!(f, "不支持或无法识别的压缩格式: {msg}"),
            Self::MissingVolume(msg) => write!(f, "分卷文件缺失: {msg}"),
            Self::WrongPassword => write!(f, "压缩包需要密码或提供的密码不正确"),
            Self::CorruptedArchive(msg) => write!(f, "压缩包已损坏: {msg}"),
            Self::Io(msg) => write!(f, "文件系统错误: {msg}"),
            Self::SevenZipFailed { exit_code, message } => {
                write!(f, "7z 解压失败 (code={exit_code:?}): {message}")
            }
        }
    }
}

impl std::error::Error for ExtractError {}

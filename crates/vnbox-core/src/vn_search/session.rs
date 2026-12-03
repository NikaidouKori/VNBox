//! 检索助手的会话列表及其 JSON 文件持久化。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::agent::{ChatMessage, ChatRole, interrupt_tool_calls};
use crate::util::generate_id;

pub const SESSIONS_FILE: &str = "vn_search_sessions.json";
const NEW_SESSION_TITLE: &str = "新对话";
const AUTO_TITLE_MAX_CHARS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSession {
    pub id: String,
    pub title: String,
    pub messages: Vec<ChatMessage>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ChatSession {
    fn new(title: &str) -> Self {
        let now = Utc::now().timestamp_millis();
        Self {
            id: generate_id("chat"),
            title: title.to_string(),
            messages: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    fn touch(&mut self) {
        self.updated_at = Utc::now().timestamp_millis();
    }

    fn has_default_title(&self) -> bool {
        self.title == NEW_SESSION_TITLE
    }
}

/// 以用户首句（首个非空行的前 16 个字符）作为会话标题。
fn auto_title(text: &str) -> String {
    let Some(first_line) = text.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return NEW_SESSION_TITLE.to_string();
    };
    if first_line.chars().count() > AUTO_TITLE_MAX_CHARS {
        let prefix: String = first_line.chars().take(AUTO_TITLE_MAX_CHARS).collect();
        format!("{prefix}...")
    } else {
        first_line.to_string()
    }
}

/// 会话列表与当前选中会话（即持久化文件的内容）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionList {
    pub sessions: Vec<ChatSession>,
    pub active_session_id: Option<String>,
}

impl SessionList {
    /// 读取会话文件；文件缺失返回空列表，文件损坏时先备份为 `*.corrupt.<ts>` 再返回空列表，
    /// 并将上次未完成的工具调用标记为中断。
    pub fn load(path: &Path) -> Self {
        let mut list = match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<Self>(&raw) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let ts = Utc::now().timestamp_millis();
                    let mut backup = path.as_os_str().to_os_string();
                    backup.push(format!(".corrupt.{ts}"));
                    let backup_path = PathBuf::from(backup);
                    match fs::rename(path, &backup_path) {
                        Ok(()) => eprintln!(
                            "[vn_search] 会话文件解析失败（{err}），已备份损坏文件至 {}",
                            backup_path.display()
                        ),
                        Err(backup_err) => eprintln!(
                            "[vn_search] 会话文件解析失败（{err}），且备份至 {} 失败：{backup_err}",
                            backup_path.display()
                        ),
                    }
                    Self::default()
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                eprintln!("[vn_search] 读取会话文件 {} 失败：{err}", path.display());
                Self::default()
            }
        };
        for session in &mut list.sessions {
            interrupt_tool_calls(&mut session.messages, "上次会话已中断");
        }
        if list.active().is_none() {
            list.active_session_id = list.sessions.first().map(|s| s.id.clone());
        }
        list
    }

    /// 原子写入会话文件（在同目录创建唯一临时文件，落盘同步后再持久化替换；Windows 下对短暂文件占用做轻量重试）。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => {
                fs::create_dir_all(p)?;
                p
            }
            _ => Path::new("."),
        };
        let mut tmp = NamedTempFile::new_in(parent)?;
        tmp.write_all(&serde_json::to_vec(self)?)?;
        tmp.as_file().sync_all()?;
        for attempt in 0..4 {
            match tmp.persist(path) {
                Ok(_) => return Ok(()),
                Err(err) => {
                    let retryable = err.error.kind() == io::ErrorKind::PermissionDenied
                        || matches!(err.error.raw_os_error(), Some(5 | 32));
                    if !retryable || attempt == 3 {
                        return Err(err.error);
                    }
                    tmp = err.file;
                    std::thread::sleep(std::time::Duration::from_millis(30 * (attempt + 1) as u64));
                }
            }
        }
        unreachable!()
    }

    pub fn active(&self) -> Option<&ChatSession> {
        let id = self.active_session_id.as_deref()?;
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut ChatSession> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    pub fn is_active(&self, id: &str) -> bool {
        self.active_session_id.as_deref() == Some(id)
    }

    fn create(&mut self, title: &str) -> String {
        let session = ChatSession::new(title);
        let id = session.id.clone();
        self.sessions.insert(0, session);
        self.active_session_id = Some(id.clone());
        id
    }

    /// 新建空白会话并设为当前会话。
    pub fn create_new(&mut self) -> String {
        self.create(NEW_SESSION_TITLE)
    }

    /// 切换当前会话；目标不存在或已是当前会话时返回 `false`。
    pub fn select(&mut self, id: &str) -> bool {
        if self.is_active(id) || !self.sessions.iter().any(|s| s.id == id) {
            return false;
        }
        self.active_session_id = Some(id.to_string());
        true
    }

    pub fn rename(&mut self, id: &str, title: &str) -> bool {
        let title = title.trim();
        match self.get_mut(id) {
            Some(session) if !title.is_empty() => {
                session.title = title.to_string();
                session.touch();
                true
            }
            _ => false,
        }
    }

    /// 删除会话；若删除的是当前会话则自动切换到列表首项。
    pub fn delete(&mut self, id: &str) {
        self.sessions.retain(|s| s.id != id);
        if self.is_active(id) {
            self.active_session_id = self.sessions.first().map(|s| s.id.clone());
        }
    }

    /// 向当前会话（不存在时自动新建）追加用户消息；首条消息会作为默认标题会话的新标题。
    /// 返回会话 ID 与追加后的完整消息历史。
    pub fn push_user_message(&mut self, text: &str) -> (String, Vec<ChatMessage>) {
        let id = match self.active() {
            Some(session) => session.id.clone(),
            None => self.create_new(),
        };
        let session = self.get_mut(&id).expect("active session exists");
        if session.messages.is_empty() && session.has_default_title() {
            session.title = auto_title(text);
        }
        session
            .messages
            .push(ChatMessage::new(ChatRole::User, text));
        session.touch();
        (id, session.messages.clone())
    }

    /// 用 Agent 推送的最新消息快照替换指定会话的消息。
    pub fn replace_messages(&mut self, id: &str, messages: Vec<ChatMessage>) {
        if let Some(session) = self.get_mut(id) {
            session.messages = messages;
            session.touch();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manages_sessions_and_titles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SESSIONS_FILE);
        let mut list = SessionList::load(&path);
        assert!(list.sessions.is_empty());
        assert!(list.active_session_id.is_none());

        let (first, history) = list.push_user_message("一二三四五六七八九十一二三四五六七\n第二行");
        assert_eq!(list.sessions.len(), 1);
        assert_eq!(list.active_session_id.as_deref(), Some(first.as_str()));
        assert_eq!(history.len(), 1);
        assert_eq!(
            list.active().unwrap().title,
            "一二三四五六七八九十一二三四五六..."
        );

        let leading_blank = list.create_new();
        let _ = list.push_user_message("\n  \n寻找白毛角色");
        assert_eq!(list.active().unwrap().title, "寻找白毛角色");
        list.delete(&leading_blank);
        assert!(list.select(&first) || list.is_active(&first));

        let second = list.create_new();
        assert!(list.is_active(&second));
        assert!(list.select(&first));
        assert!(!list.select(&first));
        assert!(list.rename(&second, " 重命名 "));
        assert!(!list.rename(&second, "  "));

        list.save(&path).unwrap();
        let reloaded = SessionList::load(&path);
        assert_eq!(reloaded.sessions.len(), 2);
        assert_eq!(reloaded.active_session_id.as_deref(), Some(first.as_str()));

        list.delete(&first);
        assert_eq!(list.active_session_id.as_deref(), Some(second.as_str()));
        list.delete(&second);
        assert!(list.sessions.is_empty());
        assert!(list.active_session_id.is_none());

        list.save(&path).unwrap();
        let reloaded_empty = SessionList::load(&path);
        assert!(reloaded_empty.sessions.is_empty());
        assert!(reloaded_empty.active_session_id.is_none());
    }

    #[test]
    fn backs_up_corrupt_session_file_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SESSIONS_FILE);
        fs::write(&path, "{ invalid json").unwrap();

        let loaded = SessionList::load(&path);
        assert!(loaded.sessions.is_empty());
        assert!(!path.exists());

        let backups: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{SESSIONS_FILE}.corrupt."))
            })
            .collect();
        assert_eq!(backups.len(), 1);
    }
}

//! 检索助手会话状态：会话列表与 Agent 生成任务的 GPUI 封装，业务逻辑位于 `vnbox_core::vn_search`。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{Context, Entity, EventEmitter, Task};
use tokio::sync::{mpsc, oneshot};
use vnbox_core::llm::LlmEndpoint;
use vnbox_core::vn_search::{SESSIONS_FILE, SessionList, interrupt_tool_calls, run_agent};

use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::settings::SettingsState;

/// 流式生成期间会话落盘的最小间隔（Agent 每个增量都会推送完整快照，逐条落盘代价过高；结束或中止时总会落盘）。
const STREAM_PERSIST_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VnSearchEvent {
    MessagesUpdated,
}

enum PersistCmd {
    Save(SessionList),
    Reload(oneshot::Sender<SessionList>),
}

pub struct VnSearchStore {
    pub history: SessionList,
    pub is_generating: bool,
    settings: Entity<SettingsState>,
    persist_tx: mpsc::UnboundedSender<PersistCmd>,
    /// 生成任务；丢弃即中止后台 Agent。
    agent_task: Option<Task<()>>,
    /// 备份恢复后的磁盘重载任务；若用户在加载完成前操作会话则自动取消。
    reload_task: Option<Task<()>>,
}

impl EventEmitter<VnSearchEvent> for VnSearchStore {}

impl VnSearchStore {
    pub fn new(settings: Entity<SettingsState>, cx: &mut Context<Self>) -> Self {
        let path: PathBuf = AppServices::get(cx).app_data_dir.join(SESSIONS_FILE);
        let history = SessionList::load(&path);

        // 串行化会话落盘与备份恢复重载：合并短时间内的多次保存；遇 Reload 时丢弃队列中旧快照避免覆盖已恢复文件。
        let (persist_tx, mut persist_rx) = mpsc::unbounded_channel::<PersistCmd>();
        Tokio::handle(cx).spawn(async move {
            let mut pending: Option<PersistCmd> = None;
            loop {
                let cmd = match pending.take() {
                    Some(cmd) => cmd,
                    None => match persist_rx.recv().await {
                        Some(cmd) => cmd,
                        None => break,
                    },
                };
                match cmd {
                    PersistCmd::Save(mut latest) => {
                        let mut superseded = false;
                        while let Ok(next) = persist_rx.try_recv() {
                            match next {
                                PersistCmd::Save(newer) => latest = newer,
                                reload @ PersistCmd::Reload(_) => {
                                    pending = Some(reload);
                                    superseded = true;
                                    break;
                                }
                            }
                        }
                        if !superseded {
                            let path = path.clone();
                            let _ = tokio::task::spawn_blocking(move || latest.save(&path)).await;
                        }
                    }
                    PersistCmd::Reload(tx) => {
                        let path = path.clone();
                        if let Ok(loaded) =
                            tokio::task::spawn_blocking(move || SessionList::load(&path)).await
                        {
                            let _ = tx.send(loaded);
                        }
                    }
                }
            }
        });

        Self {
            history,
            is_generating: false,
            settings,
            persist_tx,
            agent_task: None,
            reload_task: None,
        }
    }

    /// 持久化并通知界面刷新。
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.persist();
        Self::notify_updated(cx);
    }

    fn persist(&mut self) {
        self.reload_task = None;
        let _ = self.persist_tx.send(PersistCmd::Save(self.history.clone()));
    }

    fn notify_updated(cx: &mut Context<Self>) {
        cx.emit(VnSearchEvent::MessagesUpdated);
        cx.notify();
    }

    /// 备份恢复后从磁盘重新加载会话历史（丢弃待写旧快照且不触发写回，避免旧内存覆盖已恢复的文件）。
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        self.agent_task = None;
        self.is_generating = false;
        cx.notify();

        let (tx, rx) = oneshot::channel();
        let _ = self.persist_tx.send(PersistCmd::Reload(tx));
        self.reload_task = Some(cx.spawn(async move |this, cx| {
            let Ok(history) = rx.await else { return };
            let _ = this.update(cx, |store, cx| {
                store.reload_task = None;
                store.history = history;
                Self::notify_updated(cx);
            });
        }));
    }

    pub fn create_session(&mut self, cx: &mut Context<Self>) {
        self.stop_generating(cx);
        self.history.create_new();
        self.changed(cx);
    }

    pub fn select_session(&mut self, id: String, cx: &mut Context<Self>) {
        if self.history.is_active(&id) {
            return;
        }
        self.stop_generating(cx);
        if self.history.select(&id) {
            self.changed(cx);
        }
    }

    pub fn rename_session(&mut self, id: &str, new_title: String, cx: &mut Context<Self>) {
        if self.history.rename(id, &new_title) {
            self.changed(cx);
        }
    }

    pub fn delete_session(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.history.is_active(id) {
            self.stop_generating(cx);
        }
        self.history.delete(id);
        self.changed(cx);
    }

    pub fn stop_generating(&mut self, cx: &mut Context<Self>) {
        self.agent_task = None;
        if !std::mem::take(&mut self.is_generating) {
            return;
        }
        if let Some(id) = self.history.active_session_id.clone()
            && let Some(session) = self.history.get_mut(&id)
        {
            interrupt_tool_calls(&mut session.messages, "已中止");
        }
        self.changed(cx);
    }

    /// 校验配置并发送消息；若 AI 接口未配置，返回 `Err(面向用户的错误提示)`。
    pub fn send_message(&mut self, text: String, cx: &mut Context<Self>) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() || self.is_generating {
            return Ok(());
        }
        let ai = self.settings.read(cx).settings.ai.clone();
        LlmEndpoint::from_settings(&ai)?;

        let (session_id, history) = self.history.push_user_message(text);
        self.is_generating = true;
        self.changed(cx);

        let (update_tx, mut update_rx) = mpsc::unbounded_channel();
        let resource_dir = AppServices::get(cx).resource_dir.clone();
        let worker = Tokio::spawn(cx, run_agent(history, ai, resource_dir, update_tx));

        self.agent_task = Some(cx.spawn(async move |this, cx| {
            let mut last_persist = Instant::now();
            while let Some(mut messages) = update_rx.recv().await {
                while let Ok(newer) = update_rx.try_recv() {
                    messages = newer;
                }
                let persist = last_persist.elapsed() >= STREAM_PERSIST_INTERVAL;
                if persist {
                    last_persist = Instant::now();
                }
                let updated = this.update(cx, |store, cx| {
                    store.history.replace_messages(&session_id, messages);
                    if persist {
                        store.persist();
                    }
                    Self::notify_updated(cx);
                });
                if updated.is_err() {
                    return;
                }
            }
            let _ = worker.await;
            let _ = this.update(cx, |store, cx| {
                store.is_generating = false;
                store.agent_task = None;
                store.changed(cx);
            });
        }));
        Ok(())
    }
}

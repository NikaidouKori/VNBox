//! 会话历史的串行化落盘：合并短时间内的多次保存；备份恢复后的重载会丢弃队列中的旧快照，避免覆盖已恢复的文件。

use std::path::PathBuf;

use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};

use super::session::{SESSIONS_FILE, SessionList};

enum PersistCmd {
    Save(SessionList),
    Reload(oneshot::Sender<SessionList>),
}

/// 会话落盘句柄；所有句柄被丢弃后后台任务在写完剩余快照后退出。
#[derive(Clone)]
pub struct SessionPersister {
    tx: mpsc::UnboundedSender<PersistCmd>,
}

impl SessionPersister {
    /// 同步读取 `<app_data_dir>/vn_search_sessions.json` 并在 `runtime` 上启动落盘任务。
    pub fn start(runtime: &Handle, app_data_dir: PathBuf) -> (Self, SessionList) {
        let path = app_data_dir.join(SESSIONS_FILE);
        let history = SessionList::load(&path);
        let (tx, mut rx) = mpsc::unbounded_channel::<PersistCmd>();
        runtime.spawn(async move {
            let mut pending: Option<PersistCmd> = None;
            loop {
                let cmd = match pending.take() {
                    Some(cmd) => cmd,
                    None => match rx.recv().await {
                        Some(cmd) => cmd,
                        None => break,
                    },
                };
                match cmd {
                    PersistCmd::Save(mut latest) => {
                        let mut superseded = false;
                        while let Ok(next) = rx.try_recv() {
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
                    PersistCmd::Reload(reply) => {
                        let path = path.clone();
                        if let Ok(loaded) =
                            tokio::task::spawn_blocking(move || SessionList::load(&path)).await
                        {
                            let _ = reply.send(loaded);
                        }
                    }
                }
            }
        });
        (Self { tx }, history)
    }

    /// 提交最新会话快照（与紧随其后的快照合并写入）。
    pub fn save(&self, history: SessionList) {
        let _ = self.tx.send(PersistCmd::Save(history));
    }

    /// 丢弃队列中尚未写入的旧快照并从磁盘重新读取会话历史。
    pub async fn reload(&self) -> Option<SessionList> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(PersistCmd::Reload(reply)).ok()?;
        rx.await.ok()
    }
}

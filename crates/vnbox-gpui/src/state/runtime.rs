use std::collections::{HashMap, HashSet};

use gpui::{Context, EventEmitter, Task};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use vnbox_core::launcher::{self, LaunchGameInput, LauncherEvent};
use vnbox_core::services::save_slot::auto_backup_game_saves;

use crate::gpui_tokio::Tokio;
use crate::services::AppServices;

#[derive(Clone, Debug)]
pub enum RuntimeEvent {
    Started(String),
    Ended(String),
    SaveBackedUp(String),
    LaunchFailed { game_id: String, message: String },
    StopFailed { game_id: String, message: String },
}

/// 游戏进程运行状态 Store：运行中的会话、启动 / 结束中的标记，
/// 并把 `vnbox-core::launcher` 的生命周期事件桥接为 [`RuntimeEvent`]。
pub struct RuntimeState {
    /// `game_id -> 会话开始的 Unix 秒级时间戳`。
    running: HashMap<String, i64>,
    launching: HashSet<String>,
    stopping: HashSet<String>,
    events: UnboundedSender<LauncherEvent>,
    _pump: Task<()>,
}

impl EventEmitter<RuntimeEvent> for RuntimeState {}

impl RuntimeState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (events, mut inbox) = unbounded_channel();
        let running = AppServices::get(cx)
            .running_games
            .list()
            .into_iter()
            .map(|info| (info.game_id, info.started_at))
            .collect();
        let pump = cx.spawn(async move |this, cx| {
            while let Some(event) = inbox.recv().await {
                if this
                    .update(cx, |state, cx| state.apply_launcher_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            running,
            launching: HashSet::new(),
            stopping: HashSet::new(),
            events,
            _pump: pump,
        }
    }

    pub fn is_running(&self, game_id: &str) -> bool {
        self.running.contains_key(game_id)
    }

    pub fn started_at(&self, game_id: &str) -> Option<i64> {
        self.running.get(game_id).copied()
    }

    pub fn is_launching(&self, game_id: &str) -> bool {
        self.launching.contains(game_id)
    }

    pub fn is_stopping(&self, game_id: &str) -> bool {
        self.stopping.contains(game_id)
    }

    fn apply_launcher_event(&mut self, event: LauncherEvent, cx: &mut Context<Self>) {
        match event {
            LauncherEvent::Started(info) => {
                self.running.insert(info.game_id.clone(), info.started_at);
                cx.emit(RuntimeEvent::Started(info.game_id));
            }
            LauncherEvent::Ended(payload) => {
                let ended_id = payload.game_id;
                self.running.remove(&ended_id);
                cx.emit(RuntimeEvent::Ended(ended_id.clone()));
                self.trigger_auto_backup(ended_id, "on-exit", cx);
            }
        }
        cx.notify();
    }

    fn trigger_auto_backup(&self, game_id: String, timing: &'static str, cx: &mut Context<Self>) {
        let svc = AppServices::get(cx).clone();
        let id = game_id.clone();
        let task = Tokio::run(cx, async move {
            auto_backup_game_saves(&svc.store, id, timing).await
        });
        cx.spawn(async move |this, cx| match task.await {
            Ok(Some(_)) => {
                let _ = this.update(cx, |_, cx| {
                    cx.emit(RuntimeEvent::SaveBackedUp(game_id));
                });
            }
            Ok(None) => {}
            Err(err) => {
                eprintln!("自动备份存档失败（{timing}）：{err}");
            }
        })
        .detach();
    }

    /// 按已持久化的启动配置启动游戏；结果通过 [`RuntimeEvent`] 广播。
    pub fn launch(&mut self, game_id: String, cx: &mut Context<Self>) {
        if self.running.contains_key(&game_id) || !self.launching.insert(game_id.clone()) {
            return;
        }
        cx.notify();

        let svc = AppServices::get(cx).clone();
        let events = self.events.clone();
        let id = game_id.clone();
        let task = Tokio::run(cx, async move {
            let backed_up = match auto_backup_game_saves(&svc.store, id.clone(), "on-launch").await
            {
                Ok(slot) => slot.is_some(),
                Err(err) => {
                    eprintln!("启动前自动备份存档失败：{}", err.as_str());
                    false
                }
            };
            let input = LaunchGameInput {
                game_id: id,
                ..Default::default()
            };
            launcher::launch_game(
                svc.store,
                svc.running_games,
                svc.resource_dir,
                input,
                move |event| {
                    let _ = events.send(event);
                },
            )
            .await?;
            Ok(backed_up)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.launching.remove(&game_id);
                match result {
                    Ok(true) => cx.emit(RuntimeEvent::SaveBackedUp(game_id)),
                    Ok(false) => {}
                    Err(message) => cx.emit(RuntimeEvent::LaunchFailed { game_id, message }),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn stop(&mut self, game_id: String, cx: &mut Context<Self>) {
        if !self.is_running(&game_id) || !self.stopping.insert(game_id.clone()) {
            return;
        }
        cx.notify();

        let svc = AppServices::get(cx).clone();
        let id = game_id.clone();
        let task = Tokio::run(cx, async move {
            launcher::stop_game(&svc.running_games, &id).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.stopping.remove(&game_id);
                if let Err(message) = result {
                    cx.emit(RuntimeEvent::StopFailed { game_id, message });
                }
                cx.notify();
            });
        })
        .detach();
    }
}

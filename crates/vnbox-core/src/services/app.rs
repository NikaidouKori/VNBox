//! 应用级核心服务容器：数据目录解析、数据库初始化与运行时共享状态，以及游戏启动 / 退出时的自动备份编排。

use std::path::PathBuf;

use crate::data_files;
use crate::db::{self, Store};
use crate::error::CoreResult;
use crate::launcher::{self, LaunchGameInput, LauncherEvent, RunningGamesState};
use crate::media::IMAGE_CACHE_SUBDIR;
use crate::name_extractor::NameExtractorState;
use crate::save_finder::SaveFinderState;
use crate::services::save_slot::auto_backup_game_saves;

const BACKUP_ON_LAUNCH: &str = "on-launch";
const BACKUP_ON_EXIT: &str = "on-exit";

#[derive(Clone)]
pub struct CoreServices {
    pub store: Store,
    pub running_games: RunningGamesState,
    pub save_finder: SaveFinderState,
    pub name_extractor: NameExtractorState,
    pub app_data_dir: PathBuf,
    pub resource_dir: Option<PathBuf>,
}

impl CoreServices {
    /// 解析数据目录（`VNBOX_DATA_DIR` > `%APPDATA%\VNBox`）与可执行文件旁的 `resources` 目录，并打开数据库。
    pub fn init() -> CoreResult<Self> {
        let app_data_dir = resolve_app_data_dir();
        let store = db::init_store(&app_data_dir)?;
        let resource_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|p| p.join("resources")))
            .filter(|p| p.is_dir());
        data_files::configure_paths(app_data_dir.clone(), resource_dir.clone());
        Ok(Self {
            store,
            running_games: RunningGamesState::default(),
            save_finder: SaveFinderState::default(),
            name_extractor: NameExtractorState,
            app_data_dir,
            resource_dir,
        })
    }

    pub fn image_cache_dir(&self) -> PathBuf {
        self.app_data_dir.join(IMAGE_CACHE_SUBDIR)
    }

    /// 按已持久化的启动配置启动游戏（启动前按配置自动备份存档，失败不阻断启动）；
    /// 返回是否完成了启动前备份。生命周期事件通过 `on_event` 推送。
    pub async fn launch_game<F>(&self, game_id: String, on_event: F) -> CoreResult<bool>
    where
        F: Fn(LauncherEvent) + Send + Sync + 'static,
    {
        let backed_up =
            match auto_backup_game_saves(&self.store, game_id.clone(), BACKUP_ON_LAUNCH).await {
                Ok(slot) => slot.is_some(),
                Err(err) => {
                    eprintln!("启动前自动备份存档失败：{}", err.as_str());
                    false
                }
            };
        let input = LaunchGameInput {
            game_id,
            ..Default::default()
        };
        launcher::launch_game(
            self.store.clone(),
            self.running_games.clone(),
            self.resource_dir.clone(),
            input,
            on_event,
        )
        .await?;
        Ok(backed_up)
    }

    /// 游戏退出后按配置自动备份存档，返回是否产生了新备份。
    pub async fn backup_after_exit(&self, game_id: String) -> CoreResult<bool> {
        Ok(auto_backup_game_saves(&self.store, game_id, BACKUP_ON_EXIT)
            .await?
            .is_some())
    }

    pub async fn stop_game(&self, game_id: &str) -> CoreResult<bool> {
        launcher::stop_game(&self.running_games, game_id).await
    }
}

fn resolve_app_data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("VNBOX_DATA_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom.trim());
    }
    std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("VNBox")
}

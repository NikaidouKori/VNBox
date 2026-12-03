mod app_settings;
mod archive_password;
mod game;
mod patch;
mod play_session;
mod save_slot;
#[allow(dead_code, reason = "预留给 WebDAV 数据备份功能")]
mod sync_target;
mod tag;

pub use app_settings::{
    AiModelSettings, AppSettings, DEFAULT_SEARCH_MAX_STEPS, DEFAULT_SEARCH_PERSONA_PROMPT,
    GeneralAppearanceSettings, SEARCH_SYSTEM_PROMPT, ScraperSettings, WebDavSyncSettings,
    build_search_system_prompt,
};
pub use archive_password::ArchivePassword;
pub use game::{Game, GameStatus, LaunchConfig, SaveConfig};
pub use patch::{Patch, PatchSourceType};
pub use play_session::PlaySession;
pub use save_slot::{SaveSlot, SaveSlotSource};
#[allow(unused_imports)]
pub use sync_target::{SyncProvider, SyncTarget, SyncTargetConfig};
pub use tag::{GameTag, Tag, TagSource};

mod app_settings;
mod archive_password;
mod game;
mod patch;
mod play_session;
mod save_slot;
#[allow(dead_code, reason = "预留给 WebDAV 数据备份功能")]
mod sync_target;
mod tag;

pub use app_settings::{AppSettingsRepo, KEY_AI, KEY_APPEARANCE, KEY_SCRAPERS, KEY_SYNC};
pub use archive_password::ArchivePasswordRepo;
pub use game::{CreateGame, GameExeRecord, GameNameRepo, GameRepo};
pub use patch::{CreatePatch, PatchRepo};
pub use play_session::{PlaySessionRepo, PlayStatsSummary};
pub use save_slot::{CreateSaveSlot, SaveSlotRepo};
#[allow(unused_imports)]
pub use sync_target::SyncTargetRepo;
pub use tag::{GameTagRepo, TagRepo};

/// 与 SQLite `COLLATE NOCASE` 等价的零分配 ASCII 大小写不敏感比较。
pub(crate) fn cmp_ascii_nocase(a: &str, b: &str) -> std::cmp::Ordering {
    a.bytes()
        .map(|byte| byte.to_ascii_lowercase())
        .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()))
}

#[cfg(test)]
pub(crate) fn sample_game(id: &str, title: &str) -> CreateGame {
    CreateGame {
        id: id.to_string(),
        title: title.to_string(),
        install_dir: format!("C:\\Games\\{id}"),
        exe_rel_path: "game.exe".to_string(),
        ..Default::default()
    }
}

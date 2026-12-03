use serde::Serialize;

use crate::db::Store;
use crate::error::CoreResult;
use crate::models::{
    AiModelSettings, AppSettings, GeneralAppearanceSettings, ScraperSettings, WebDavSyncSettings,
};

pub const KEY_APPEARANCE: &str = "appearance";
pub const KEY_SYNC: &str = "sync";
pub const KEY_SCRAPERS: &str = "scrapers";
pub const KEY_AI: &str = "ai";

/// 应用全局设置 (`settings.json`) 仓储。
pub struct AppSettingsRepo;

impl AppSettingsRepo {
    /// 读取全部应用设置，缺失的分组或字段回退为默认值。
    pub fn get_all(store: &Store) -> CoreResult<AppSettings> {
        Ok(store.read_settings(Clone::clone))
    }

    /// 保存单个设置分组（幂等更新）。
    pub fn save_section<T: Serialize>(store: &Store, key: &str, value: &T) -> CoreResult<()> {
        let raw = serde_json::to_value(value)
            .map_err(|err| format!("serialize app_settings.{key}: {err}"))?;
        store.mutate_settings(|settings| {
            match key {
                KEY_APPEARANCE => {
                    settings.appearance = serde_json::from_value::<GeneralAppearanceSettings>(raw)
                        .map_err(|err| format!("deserialize app_settings.{key}: {err}"))?;
                }
                KEY_SYNC => {
                    settings.sync = serde_json::from_value::<WebDavSyncSettings>(raw)
                        .map_err(|err| format!("deserialize app_settings.{key}: {err}"))?;
                }
                KEY_SCRAPERS => {
                    settings.scrapers = serde_json::from_value::<ScraperSettings>(raw)
                        .map_err(|err| format!("deserialize app_settings.{key}: {err}"))?;
                }
                KEY_AI => {
                    settings.ai = serde_json::from_value::<AiModelSettings>(raw)
                        .map_err(|err| format!("deserialize app_settings.{key}: {err}"))?;
                }
                _ => return Err(format!("未知的应用设置分组：{key}").into()),
            }
            Ok(((), true))
        })
    }

    /// 原子保存全部设置分组。
    pub fn save_all(store: &Store, settings: &AppSettings) -> CoreResult<()> {
        store.mutate_settings(|current| {
            *current = settings.clone();
            Ok(((), true))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory_store;

    #[test]
    fn app_settings_defaults_and_persistence() {
        let store = memory_store();

        let initial = AppSettingsRepo::get_all(&store).unwrap();
        assert_eq!(initial, AppSettings::default());

        let custom_appearance = GeneralAppearanceSettings {
            theme_preference: "dark".to_string(),
            auto_theme_from_background: false,
            minimize_on_game_launch: false,
            track_playtime: true,
            default_install_dir: "E:\\Galgame".to_string(),
            custom_background: Some("bg-test-0001.png".to_string()),
            custom_background_dark: Some(true),
            default_cover: Some("cover-test-0002.jpg".to_string()),
            default_fanart: Some("fanart-test-0003.webp".to_string()),
        };
        AppSettingsRepo::save_section(&store, KEY_APPEARANCE, &custom_appearance).unwrap();

        let fetched = AppSettingsRepo::get_all(&store).unwrap();
        assert_eq!(fetched.appearance, custom_appearance);
        assert_eq!(fetched.sync, WebDavSyncSettings::default());

        let full = AppSettings {
            appearance: custom_appearance,
            sync: WebDavSyncSettings {
                enabled: true,
                server_url: "https://dav.example.com/dav/".to_string(),
                username: "user".to_string(),
                password: "secret".to_string(),
                remote_path: "/VNBox".to_string(),
                auto_sync_interval: "daily".to_string(),
                last_synced_at: Some("2026-11-25T00:00:00.000Z".to_string()),
                last_exported_at: None,
            },
            scrapers: ScraperSettings {
                bangumi_api_key: "bgm-key".to_string(),
                steamgriddb_api_key: "sgdb-key".to_string(),
                preferred_language: "ja-JP".to_string(),
                download_fanart: false,
                timeout_seconds: 20,
                proxy_url: "http://127.0.0.1:7890".to_string(),
            },
            ai: AiModelSettings {
                provider: "deepseek".to_string(),
                base_url: "https://api.deepseek.com/v1".to_string(),
                api_key: "sk-test".to_string(),
                model: "deepseek-chat".to_string(),
                temperature: 0.5,
                auto_translate_summary: false,
                search_max_steps: 7,
                search_persona_prompt: "Custom persona prompt".to_string(),
            },
        };
        AppSettingsRepo::save_all(&store, &full).unwrap();

        let reloaded = AppSettingsRepo::get_all(&store).unwrap();
        assert_eq!(reloaded, full);
    }
}

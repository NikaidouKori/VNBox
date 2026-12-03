//! 外观业务规则：主题偏好解析、背景图明暗自动主题、外观资源文件定位与默认横幅预计算缓存。

use std::path::{Path, PathBuf};

use image::Frame;

use super::app_settings::{
    AppearanceAssetKind, BACKGROUND_SUBDIR, clear_appearance_asset, set_appearance_asset_from_path,
};
use crate::db::Store;
use crate::error::{CoreResult, run_blocking};
use crate::media::{
    HeroImage, decode_bgra_frames, default_fanart_cache_path, is_supported_image_path,
    read_hero_cache, write_hero_cache_from_path,
};
use crate::models::{AppSettings, GeneralAppearanceSettings, ScraperSettings};
use crate::util::is_safe_filename;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreference {
    Light,
    Dark,
    System,
}

impl ThemePreference {
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    pub fn of(appearance: &GeneralAppearanceSettings) -> Self {
        Self::from_str_lossy(&appearance.theme_preference)
    }
}

/// 最终是否使用深色主题：显式偏好优先；「跟随系统」时若开启了按背景图自动切换且背景图明暗已知，则以背景图为准。
pub fn resolve_dark_theme(
    appearance: &GeneralAppearanceSettings,
    detected_bg_dark: Option<bool>,
    has_background: bool,
    system_dark: bool,
) -> bool {
    match ThemePreference::of(appearance) {
        ThemePreference::Light => false,
        ThemePreference::Dark => true,
        ThemePreference::System => detected_bg_dark
            .filter(|_| appearance.auto_theme_from_background && has_background)
            .unwrap_or(system_dark),
    }
}

/// 写入新背景图的明暗分析结果；开启「按背景图自动切换」时同步切换主题偏好。
pub fn apply_background_analysis(
    appearance: &mut GeneralAppearanceSettings,
    bg_dark: Option<bool>,
) {
    appearance.custom_background_dark = bg_dark;
    if let Some(dark) = bg_dark
        && appearance.auto_theme_from_background
    {
        let pref = if dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        appearance.theme_preference = pref.as_str().to_string();
    }
}

/// 清除背景图后恢复「跟随系统」主题。
pub fn reset_background_theme(appearance: &mut GeneralAppearanceSettings) {
    appearance.custom_background_dark = None;
    appearance.theme_preference = ThemePreference::System.as_str().to_string();
}

/// 资源文件已落盘后同步内存中的文件名（切换背景图时清空旧的明暗缓存）。
pub fn set_asset_filename(
    appearance: &mut GeneralAppearanceSettings,
    kind: AppearanceAssetKind,
    filename: Option<String>,
) {
    match kind {
        AppearanceAssetKind::Background => {
            if appearance.custom_background != filename {
                appearance.custom_background_dark = None;
            }
            appearance.custom_background = filename;
        }
        AppearanceAssetKind::Cover => appearance.default_cover = filename,
        AppearanceAssetKind::Fanart => appearance.default_fanart = filename,
    }
}

/// 外观资源文件名对应的实际文件路径（文件名不安全或文件不存在时返回 `None`）。
pub fn resolve_asset_path(app_data_dir: &Path, filename: Option<&str>) -> Option<PathBuf> {
    let name = filename.map(str::trim).filter(|s| is_safe_filename(s))?;
    let path = app_data_dir.join(BACKGROUND_SUBDIR).join(name);
    path.is_file().then_some(path)
}

/// 规范化的全局网络代理地址（空字符串返回 `None`）。
pub fn proxy_url(scrapers: &ScraperSettings) -> Option<String> {
    let trimmed = scrapers.proxy_url.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// 同步解码当前自定义壁纸（BGRA 帧）。
pub fn load_custom_background(
    app_data_dir: &Path,
    settings: &AppSettings,
) -> Option<(PathBuf, Vec<Frame>)> {
    let path = resolve_asset_path(
        app_data_dir,
        settings.appearance.custom_background.as_deref(),
    )?;
    let frames = decode_bgra_frames(&path)?;
    Some((path, frames))
}

/// 读取已预计算的全局默认横幅缓存。
pub fn load_default_fanart(
    app_data_dir: &Path,
    settings: &AppSettings,
) -> Option<(PathBuf, HeroImage)> {
    let path = resolve_asset_path(app_data_dir, settings.appearance.default_fanart.as_deref())?;
    let hero = read_hero_cache(&default_fanart_cache_path(app_data_dir))?;
    Some((path, hero))
}

/// 设置外观资源：校验格式，默认横幅先构建预计算缓存，再拷贝文件并记录文件名。
/// 返回新文件名及（默认横幅时）已构建好的横幅图像。
pub async fn set_appearance_asset(
    store: &Store,
    app_data_dir: &Path,
    kind: AppearanceAssetKind,
    path: PathBuf,
) -> CoreResult<(String, Option<HeroImage>)> {
    if !is_supported_image_path(&path) {
        return Err("不支持该文件格式，请选择图片文件".into());
    }
    let prebuilt = if kind == AppearanceAssetKind::Fanart {
        let src = path.clone();
        let cache_path = default_fanart_cache_path(app_data_dir);
        let built = run_blocking(move || write_hero_cache_from_path(&src, &cache_path))
            .await
            .map_err(|_| "图片处理失败，请更换其他图片重试")??;
        Some(built)
    } else {
        None
    };
    let source = path.to_string_lossy().into_owned();
    let filename = set_appearance_asset_from_path(store, app_data_dir, kind, source).await?;
    Ok((filename, prebuilt))
}

/// 清除外观资源（默认横幅同时删除其预计算缓存）。
pub async fn clear_appearance_asset_with_cache(
    store: &Store,
    app_data_dir: &Path,
    kind: AppearanceAssetKind,
) -> CoreResult<()> {
    clear_appearance_asset(store, app_data_dir, kind).await?;
    if kind == AppearanceAssetKind::Fanart {
        let _ = tokio::fs::remove_file(default_fanart_cache_path(app_data_dir)).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_theme_follows_background_only_when_auto() {
        let mut appearance = GeneralAppearanceSettings::default();
        assert!(resolve_dark_theme(&appearance, Some(true), true, false));
        assert!(!resolve_dark_theme(&appearance, Some(true), false, false));
        appearance.auto_theme_from_background = false;
        assert!(!resolve_dark_theme(&appearance, Some(true), true, false));
        appearance.theme_preference = "dark".into();
        assert!(resolve_dark_theme(&appearance, None, false, false));
    }

    #[test]
    fn background_analysis_switches_preference_when_auto() {
        let mut appearance = GeneralAppearanceSettings::default();
        apply_background_analysis(&mut appearance, Some(false));
        assert_eq!(appearance.theme_preference, "light");
        assert_eq!(appearance.custom_background_dark, Some(false));
        reset_background_theme(&mut appearance);
        assert_eq!(appearance.theme_preference, "system");
        assert_eq!(appearance.custom_background_dark, None);
    }
}

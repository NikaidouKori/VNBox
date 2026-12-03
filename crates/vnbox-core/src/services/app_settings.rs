use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::db::Store;
use crate::error::{CoreResult, run_blocking};
use crate::models::{
    AiModelSettings, AppSettings, GeneralAppearanceSettings, ScraperSettings, WebDavSyncSettings,
};
use crate::repo::{AppSettingsRepo, KEY_AI, KEY_APPEARANCE, KEY_SCRAPERS, KEY_SYNC};
use crate::util::{detect_mime_type, generate_id, is_safe_filename};

pub const BACKGROUND_SUBDIR: &str = "background";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppearanceAssetKind {
    Background,
    Cover,
    Fanart,
}

impl AppearanceAssetKind {
    fn id_prefix(self) -> &'static str {
        match self {
            Self::Background => "bg",
            Self::Cover => "cover",
            Self::Fanart => "fanart",
        }
    }

    fn slot_mut(self, appearance: &mut GeneralAppearanceSettings) -> &mut Option<String> {
        match self {
            Self::Background => &mut appearance.custom_background,
            Self::Cover => &mut appearance.default_cover,
            Self::Fanart => &mut appearance.default_fanart,
        }
    }
}

fn extension_from_name(name: &str) -> Option<&'static str> {
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        "webp" => Some("webp"),
        "avif" => Some("avif"),
        "gif" => Some("gif"),
        _ => None,
    }
}

fn extension_from_bytes(bytes: &[u8]) -> Option<&'static str> {
    match detect_mime_type(bytes) {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/avif" => Some("avif"),
        "image/gif" => Some("gif"),
        _ => None,
    }
}

fn resolve_image_extension(file_name: &str, bytes_hint: Option<&[u8]>) -> &'static str {
    extension_from_name(file_name)
        .or_else(|| bytes_hint.and_then(extension_from_bytes))
        .unwrap_or("png")
}

fn copy_asset_file(
    bg_dir: &Path,
    kind: AppearanceAssetKind,
    source_path: &Path,
) -> Result<String, String> {
    if !source_path.is_file() {
        return Err(format!("所选图片文件不存在: {}", source_path.display()));
    }
    fs::create_dir_all(bg_dir).map_err(|e| format!("创建资源目录失败: {e}"))?;

    let file_name = source_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let header_hint = if extension_from_name(file_name).is_none() {
        fs::File::open(source_path).ok().and_then(|mut f| {
            let mut buf = [0u8; 16];
            let n = f.read(&mut buf).ok()?;
            Some(buf[..n].to_vec())
        })
    } else {
        None
    };
    let ext = resolve_image_extension(file_name, header_hint.as_deref());
    let dest_name = format!("{}.{ext}", generate_id(kind.id_prefix()));
    let dest_path = bg_dir.join(&dest_name);

    fs::copy(source_path, &dest_path).map_err(|e| format!("拷贝图片文件失败: {e}"))?;
    Ok(dest_name)
}

fn write_asset_bytes(
    bg_dir: &Path,
    kind: AppearanceAssetKind,
    file_name: &str,
    bytes: &[u8],
) -> Result<String, String> {
    if bytes.is_empty() {
        return Err("图片内容为空".to_string());
    }
    fs::create_dir_all(bg_dir).map_err(|e| format!("创建资源目录失败: {e}"))?;

    let ext = resolve_image_extension(file_name, Some(bytes));
    let dest_name = format!("{}.{ext}", generate_id(kind.id_prefix()));
    let dest_path = bg_dir.join(&dest_name);

    fs::write(&dest_path, bytes).map_err(|e| format!("写入图片文件失败: {e}"))?;
    Ok(dest_name)
}

fn remove_asset_file(bg_dir: &Path, filename: Option<&str>) {
    if let Some(name) = filename
        && is_safe_filename(name)
    {
        let _ = fs::remove_file(bg_dir.join(name));
    }
}

async fn persist_asset_filename(
    store: &Store,
    bg_dir: PathBuf,
    kind: AppearanceAssetKind,
    next_filename: Option<String>,
) -> CoreResult<Option<String>> {
    let prev_filename = store.mutate_settings(|settings| {
        let slot = kind.slot_mut(&mut settings.appearance);
        let prev = slot.take();
        *slot = next_filename.clone();
        if kind == AppearanceAssetKind::Background && prev.as_deref() != next_filename.as_deref() {
            settings.appearance.custom_background_dark = None;
        }
        Ok((prev, true))
    })?;

    if prev_filename.as_deref() != next_filename.as_deref() {
        let _ = run_blocking(move || {
            remove_asset_file(&bg_dir, prev_filename.as_deref());
        })
        .await;
    }

    Ok(next_filename)
}

pub async fn get_app_settings(store: &Store) -> CoreResult<AppSettings> {
    AppSettingsRepo::get_all(store)
}

pub async fn save_app_settings(store: &Store, settings: AppSettings) -> CoreResult<AppSettings> {
    AppSettingsRepo::save_all(store, &settings)?;
    Ok(settings)
}

pub async fn save_appearance_settings(
    store: &Store,
    appearance: GeneralAppearanceSettings,
) -> CoreResult<GeneralAppearanceSettings> {
    AppSettingsRepo::save_section(store, KEY_APPEARANCE, &appearance)?;
    Ok(appearance)
}

/// 选择本地外观资源（自定义背景 / 默认封面 / 默认横幅）：拷贝文件到 `<app_data_dir>/background/`，并在设置中仅记录文件名。
pub async fn set_appearance_asset_from_path(
    store: &Store,
    app_data_dir: &Path,
    kind: AppearanceAssetKind,
    source_path: String,
) -> CoreResult<String> {
    let bg_dir = app_data_dir.join(BACKGROUND_SUBDIR);
    let copy_dir = bg_dir.clone();
    let filename =
        run_blocking(move || copy_asset_file(&copy_dir, kind, Path::new(&source_path))).await??;

    if let Err(err) =
        persist_asset_filename(store, bg_dir.clone(), kind, Some(filename.clone())).await
    {
        let cleanup_name = filename;
        let _ = run_blocking(move || remove_asset_file(&bg_dir, Some(&cleanup_name))).await;
        return Err(err);
    }

    Ok(filename)
}

/// 通过二进制数据保存外观资源（供拖放上传使用）：写入 `<app_data_dir>/background/`，并在设置中仅记录文件名。
pub async fn set_appearance_asset_from_bytes(
    store: &Store,
    app_data_dir: &Path,
    kind: AppearanceAssetKind,
    file_name: String,
    bytes: Vec<u8>,
) -> CoreResult<String> {
    let bg_dir = app_data_dir.join(BACKGROUND_SUBDIR);
    let write_dir = bg_dir.clone();
    let filename =
        run_blocking(move || write_asset_bytes(&write_dir, kind, &file_name, &bytes)).await??;

    if let Err(err) =
        persist_asset_filename(store, bg_dir.clone(), kind, Some(filename.clone())).await
    {
        let cleanup_name = filename;
        let _ = run_blocking(move || remove_asset_file(&bg_dir, Some(&cleanup_name))).await;
        return Err(err);
    }

    Ok(filename)
}

/// 清除外观资源（自定义背景 / 默认封面 / 默认横幅）：清空文件名记录并删除旧文件。
pub async fn clear_appearance_asset(
    store: &Store,
    app_data_dir: &Path,
    kind: AppearanceAssetKind,
) -> CoreResult<()> {
    let bg_dir = app_data_dir.join(BACKGROUND_SUBDIR);
    persist_asset_filename(store, bg_dir, kind, None).await?;
    Ok(())
}

pub async fn save_sync_settings(
    store: &Store,
    sync: WebDavSyncSettings,
) -> CoreResult<WebDavSyncSettings> {
    AppSettingsRepo::save_section(store, KEY_SYNC, &sync)?;
    Ok(sync)
}

pub async fn save_scraper_settings(
    store: &Store,
    scrapers: ScraperSettings,
) -> CoreResult<ScraperSettings> {
    AppSettingsRepo::save_section(store, KEY_SCRAPERS, &scrapers)?;
    Ok(scrapers)
}

pub async fn save_ai_settings(store: &Store, ai: AiModelSettings) -> CoreResult<AiModelSettings> {
    AppSettingsRepo::save_section(store, KEY_AI, &ai)?;
    Ok(ai)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{block_on, memory_store};

    #[test]
    fn copy_replace_and_clear_appearance_assets() {
        block_on(async {
            let store = memory_store();
            let root = std::env::temp_dir().join(generate_id("vnbox-bg-test"));
            let bg_dir = root.join(BACKGROUND_SUBDIR);
            fs::create_dir_all(&root).unwrap();

            let src_file = root.join("wallpaper.jpg");
            fs::write(&src_file, [0xFF, 0xD8, 0xFF, 0xE0]).unwrap();

            // 1. Background copied from path
            let bg_name =
                copy_asset_file(&bg_dir, AppearanceAssetKind::Background, &src_file).unwrap();
            assert!(is_safe_filename(&bg_name));
            assert!(bg_name.starts_with("bg-"));
            assert!(bg_name.ends_with(".jpg"));
            assert!(bg_dir.join(&bg_name).is_file());

            persist_asset_filename(
                &store,
                bg_dir.clone(),
                AppearanceAssetKind::Background,
                Some(bg_name.clone()),
            )
            .await
            .unwrap();

            // 2. Default cover & fanart written independently
            let png_bytes = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00];
            let cover_name =
                write_asset_bytes(&bg_dir, AppearanceAssetKind::Cover, "cover", &png_bytes)
                    .unwrap();
            assert!(cover_name.starts_with("cover-"));
            assert!(cover_name.ends_with(".png"));

            let fanart_name =
                copy_asset_file(&bg_dir, AppearanceAssetKind::Fanart, &src_file).unwrap();
            assert!(fanart_name.starts_with("fanart-"));
            assert!(fanart_name.ends_with(".jpg"));

            persist_asset_filename(
                &store,
                bg_dir.clone(),
                AppearanceAssetKind::Cover,
                Some(cover_name.clone()),
            )
            .await
            .unwrap();
            persist_asset_filename(
                &store,
                bg_dir.clone(),
                AppearanceAssetKind::Fanart,
                Some(fanart_name.clone()),
            )
            .await
            .unwrap();

            let saved = AppSettingsRepo::get_all(&store).unwrap();
            assert_eq!(
                saved.appearance.custom_background.as_deref(),
                Some(bg_name.as_str())
            );
            assert_eq!(
                saved.appearance.default_cover.as_deref(),
                Some(cover_name.as_str())
            );
            assert_eq!(
                saved.appearance.default_fanart.as_deref(),
                Some(fanart_name.as_str())
            );

            // 3. Replacing background deletes old background but leaves cover & fanart intact
            let bg_name_2 =
                write_asset_bytes(&bg_dir, AppearanceAssetKind::Background, "drop", &png_bytes)
                    .unwrap();
            persist_asset_filename(
                &store,
                bg_dir.clone(),
                AppearanceAssetKind::Background,
                Some(bg_name_2.clone()),
            )
            .await
            .unwrap();
            assert!(!bg_dir.join(&bg_name).exists());
            assert!(bg_dir.join(&bg_name_2).is_file());
            assert!(bg_dir.join(&cover_name).is_file());
            assert!(bg_dir.join(&fanart_name).is_file());

            // 4. Clearing cover deletes cover file and sets field to None
            persist_asset_filename(&store, bg_dir.clone(), AppearanceAssetKind::Cover, None)
                .await
                .unwrap();
            let after_clear = AppSettingsRepo::get_all(&store).unwrap();
            assert_eq!(after_clear.appearance.default_cover, None);
            assert!(!bg_dir.join(&cover_name).exists());
            assert!(bg_dir.join(&fanart_name).is_file());

            let _ = fs::remove_dir_all(&root);
        });
    }
}

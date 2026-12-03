use std::path::PathBuf;

use serde::Deserialize;

use crate::db::Store;
use crate::error::{CoreResult, run_blocking};
use crate::repo::GameRepo;
use crate::save_finder::scanner::GameScanContext;
use crate::save_finder::{SaveDirCandidate, SaveFinderState};
use crate::util::clean_text;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanGameSaveInput {
    pub game_id: Option<String>,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub developer: Option<String>,
    pub install_dir: Option<String>,
    pub exe_rel_path: Option<String>,
    pub engine: Option<String>,
    pub limit: Option<usize>,
}

fn extract_aliases_from_extra(extra: &serde_json::Value) -> Vec<String> {
    extra
        .get("aliases")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 结合 `Winapp2` 黑名单剪枝与内置纯 Rust GBDT 排序模型扫描候选存档目录。
pub async fn scan_game_save_candidates(
    store: &Store,
    finder: SaveFinderState,
    resource_dir: Option<PathBuf>,
    input: ScanGameSaveInput,
) -> CoreResult<Vec<SaveDirCandidate>> {
    let db_game = if let Some(ref gid) = input.game_id {
        GameRepo::find_by_id(store, gid)?
    } else {
        None
    };

    let title = clean_text(input.title)
        .or_else(|| db_game.as_ref().map(|g| g.title.clone()))
        .unwrap_or_default();
    let original_title = clean_text(input.original_title)
        .or_else(|| db_game.as_ref().and_then(|g| g.original_title.clone()));
    let developer =
        clean_text(input.developer).or_else(|| db_game.as_ref().and_then(|g| g.developer.clone()));
    let install_dir = clean_text(input.install_dir)
        .or_else(|| db_game.as_ref().map(|g| g.install_dir.clone()))
        .unwrap_or_default();
    let exe_rel_path = clean_text(input.exe_rel_path)
        .or_else(|| db_game.as_ref().map(|g| g.exe_rel_path.clone()))
        .unwrap_or_default();
    let engine =
        clean_text(input.engine).or_else(|| db_game.as_ref().and_then(|g| g.engine.clone()));
    let last_played_at = db_game.as_ref().and_then(|g| g.last_played_at);
    let aliases = db_game
        .as_ref()
        .and_then(|g| g.extra_json.as_ref())
        .map(extract_aliases_from_extra)
        .unwrap_or_default();

    let ctx = GameScanContext {
        title,
        original_title,
        developer,
        install_dir,
        exe_rel_path,
        engine,
        aliases,
        last_played_at,
    };

    let limit = input.limit.unwrap_or(5).clamp(1, 10);

    Ok(
        run_blocking(move || -> Result<Vec<SaveDirCandidate>, String> {
            let blacklist = finder.get_or_init_blacklist(resource_dir.as_deref())?;
            finder.scan_and_rank(resource_dir.as_deref(), &ctx, &blacklist, limit)
        })
        .await??,
    )
}

/// 展开常见 Windows 环境变量（如 `%APPDATA%`、`%USERPROFILE%`）。
pub fn expand_windows_env_vars(raw: &str) -> PathBuf {
    let mut result = raw.trim().to_string();
    if !result.contains('%') {
        return PathBuf::from(result);
    }
    for var in [
        "APPDATA",
        "LOCALAPPDATA",
        "USERPROFILE",
        "PUBLIC",
        "PROGRAMDATA",
    ] {
        let token = format!("%{var}%");
        let upper = result.to_ascii_uppercase();
        if let Some(pos) = upper.find(&token)
            && let Ok(val) = std::env::var(var)
        {
            result.replace_range(pos..pos + token.len(), &val);
        }
    }
    PathBuf::from(result)
}

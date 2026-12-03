use std::path::{Path, PathBuf};

use crate::error::{CoreResult, run_blocking};
use crate::name_extractor::{ExtractedTitle, NameExtractorState};
use crate::pe_version::{is_generic_game_label, probe_exe_metadata};

/// 使用内置纯 Rust 字节级 TCN 模型从原始文件名或文件夹名中提取游戏标题；
/// 若输入为 `Game.exe` / `game` 等通用名称且提供了 `exe_path`，自动回退读取 PE 版本资源。
pub async fn extract_game_title(
    state: NameExtractorState,
    resource_dir: Option<PathBuf>,
    raw_name: String,
    exe_path: Option<String>,
) -> CoreResult<ExtractedTitle> {
    Ok(run_blocking(move || {
        let effective_input = if is_generic_game_label(&raw_name)
            && let Some(ref p) = exe_path
            && let Some(pe) = probe_exe_metadata(Path::new(p.trim()))
            && let Some(pe_title) = pe.primary_title()
        {
            pe_title.to_string()
        } else {
            raw_name
        };
        state.extract(resource_dir.as_deref(), &effective_input)
    })
    .await??)
}

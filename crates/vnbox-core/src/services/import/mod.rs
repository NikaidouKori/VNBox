//! 游戏导入流程的业务步骤：可执行文件直接入库，或预检 / 解压压缩包后选择可执行文件入库。
//! UI 层只负责弹窗与文件选择，按顺序调用这里的步骤函数。

mod paths;

use std::path::{Path, PathBuf};

pub use paths::{
    derive_archive_folder_name, is_executable_path, resolve_executable_selection,
    select_name_extraction_input, split_path,
};

use super::extractor::{ExtractArchiveRequest, inspect_archive, resolve_extract_output_dir};
use super::library::CreateGameInput;
use super::name_extractor::extract_game_title;
use crate::error::CoreResult;
use crate::name_extractor::NameExtractorState;

/// 解压失败信息是否由密码错误 / 缺失导致（需要提示用户输入密码）。
pub fn is_password_error(message: &str) -> bool {
    message.contains("密码")
}

/// 选中文件的显示名称（路径最后一段，为空时回退为完整路径）。
pub fn display_file_name(path: &str) -> String {
    let (_, file_name) = split_path(path);
    if file_name.is_empty() {
        path.to_string()
    } else {
        file_name
    }
}

/// 压缩包预检结果。
pub enum ArchivePlan {
    /// 分卷不完整，无法解压。
    MissingParts(Vec<String>),
    /// 可以解压至 `output_dir`。
    Ready { output_dir: String },
}

/// 预检压缩包并推导解压目录（优先使用设置中的默认安装目录，其次为压缩包所在目录）。
pub async fn plan_archive_import(
    resource_dir: Option<&Path>,
    source_path: &str,
    default_install_dir: &str,
) -> CoreResult<ArchivePlan> {
    let inspection = inspect_archive(resource_dir, source_path.to_string()).await?;
    if !inspection.missing_parts.is_empty() {
        return Ok(ArchivePlan::MissingParts(inspection.missing_parts));
    }
    let entry = if inspection.entry_path.is_empty() {
        source_path
    } else {
        inspection.entry_path.as_str()
    };
    let folder_name = derive_archive_folder_name(entry, inspection.is_disguised);
    let preferred_dir = Some(default_install_dir.trim()).filter(|d| !d.is_empty());
    Ok(ArchivePlan::Ready {
        output_dir: resolve_extract_output_dir(source_path, preferred_dir, &folder_name),
    })
}

/// 导入流程的解压请求：自动尝试密码本与手动输入的密码，递归解压嵌套压缩包并保留源文件。
pub fn import_extract_request(
    source_path: String,
    output_dir: String,
    passwords: Vec<String>,
) -> ExtractArchiveRequest {
    ExtractArchiveRequest {
        task_id: None,
        source_path,
        output_dir,
        password: None,
        passwords: Some(passwords),
        use_password_book: Some(true),
        extract_nested: Some(true),
        max_nested_depth: None,
        delete_nested_archives: Some(true),
        delete_source_after_extract: Some(false),
        overwrite: Some(true),
    }
}

/// 由选中的可执行文件构建入库参数：拆分安装目录 / 相对路径，并通过内置模型识别游戏标题
/// （识别失败时回退为文件名或上层目录名）。
pub async fn prepare_executable_import(
    extractor: NameExtractorState,
    resource_dir: Option<PathBuf>,
    exe_path: String,
    base_dir: Option<String>,
) -> CreateGameInput {
    let (install_dir, exe_rel_path) = resolve_executable_selection(&exe_path, base_dir.as_deref());
    let raw_name = select_name_extraction_input(&exe_path, base_dir.as_deref());
    let title =
        match extract_game_title(extractor, resource_dir, raw_name.clone(), Some(exe_path)).await {
            Ok(res) if !res.title.trim().is_empty() => res.title.trim().to_string(),
            _ => raw_name,
        };
    CreateGameInput {
        title,
        install_dir,
        exe_rel_path: Some(exe_rel_path),
        ..Default::default()
    }
}

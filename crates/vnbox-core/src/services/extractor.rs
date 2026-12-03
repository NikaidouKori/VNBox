use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::Store;
use crate::error::{CoreResult, run_blocking};
use crate::extractor::{
    ArchiveInspection, ExtractOptions, ExtractProgress, ExtractResult, Extractor,
    PasswordCandidate, has_existing_root, sanitize_output_dir,
};
use crate::repo::ArchivePasswordRepo;
use crate::util::generate_id;

/// 前端发起解压任务的请求参数。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractArchiveRequest {
    /// 可选任务 ID（用于前端匹配进度事件；不传则自动生成）。
    pub task_id: Option<String>,
    /// 源压缩包路径（支持单文件、任意分卷文件或伪装后缀文件）。
    pub source_path: String,
    /// 解压输出目录。
    pub output_dir: String,
    /// 可选单个指定密码（最高优先级）。
    pub password: Option<String>,
    /// 可选多个指定密码（按顺序尝试）。
    pub passwords: Option<Vec<String>>,
    /// 是否自动尝试密码本中的密码（默认 `true`）。
    pub use_password_book: Option<bool>,
    /// 是否自动递归解压嵌套压缩包（默认 `true`）。
    pub extract_nested: Option<bool>,
    /// 最大嵌套解压深度（默认 `10`）。
    pub max_nested_depth: Option<usize>,
    /// 嵌套压缩包解压成功后是否删除中间压缩包（默认 `true`）。
    pub delete_nested_archives: Option<bool>,
    /// 全部解压成功后是否删除最外层源压缩包（默认 `false`）。
    pub delete_source_after_extract: Option<bool>,
    /// 目标文件已存在时是否覆盖（默认 `true`）。
    pub overwrite: Option<bool>,
}

/// 推送给 UI 层的实时解压进度事件负载。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractProgressEvent {
    pub task_id: String,
    #[serde(flatten)]
    pub progress: ExtractProgress,
}

/// 返回清理后的路径（若为空或盘符不存在则返回 `None`）。
fn usable_dir(path: PathBuf) -> Option<PathBuf> {
    (!path.as_os_str().is_empty() && has_existing_root(&path)).then_some(path)
}

/// 根据首选安装目录与源压缩包位置推导有效的默认解压目录。
pub fn resolve_extract_output_dir(
    source_path: &str,
    preferred_base_dir: Option<&str>,
    folder_name: &str,
) -> String {
    let folder = folder_name.trim().trim_end_matches(['.', ' ']);
    let folder = if folder.is_empty() {
        "ExtractedGame"
    } else {
        folder
    };

    let base = preferred_base_dir
        .and_then(|raw| usable_dir(sanitize_output_dir(Path::new(raw))))
        .or_else(|| {
            let source = sanitize_output_dir(Path::new(source_path));
            usable_dir(source.parent()?.to_path_buf())
        })
        .unwrap_or_else(std::env::temp_dir);

    sanitize_output_dir(&base.join(folder))
        .display()
        .to_string()
}

/// 读取密码本全部条目作为解压候选密码。
pub(crate) fn load_password_book(store: &Store) -> CoreResult<Vec<PasswordCandidate>> {
    Ok(ArchivePasswordRepo::list_all(store)
        .map_err(|e| format!("读取密码本失败: {}", e.as_str()))?
        .into_iter()
        .map(|item| PasswordCandidate::from_book(item.id, item.password))
        .collect())
}

/// 将命中的密码本条目标记为最近使用。
pub(crate) fn mark_passwords_used(store: &Store, ids: &[String]) {
    for pwd_id in ids {
        let _ = ArchivePasswordRepo::mark_used(store, pwd_id);
    }
}

/// 预检压缩包信息（格式、分卷状态、缺失分卷、后缀伪装与是否加密）。
pub async fn inspect_archive(
    resource_dir: Option<&Path>,
    source_path: String,
) -> CoreResult<ArchiveInspection> {
    let extractor = Extractor::from_resource_dir(resource_dir)?;
    let path = sanitize_output_dir(Path::new(&source_path));
    Ok(run_blocking(move || extractor.inspect(&path)).await??)
}

/// 执行压缩包解压（支持分卷压缩、后缀更改、嵌套压缩、指定密码与密码本自动尝试）。
pub async fn extract_archive<F>(
    store: &Store,
    resource_dir: Option<&Path>,
    request: ExtractArchiveRequest,
    mut on_progress: F,
) -> CoreResult<ExtractResult>
where
    F: FnMut(ExtractProgressEvent) + Send + 'static,
{
    let extractor = Extractor::from_resource_dir(resource_dir)?;
    let task_id = request
        .task_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| generate_id("extract"));

    let mut explicit_passwords: Vec<String> = Vec::new();
    for pwd in request
        .password
        .into_iter()
        .chain(request.passwords.into_iter().flatten())
    {
        if !pwd.is_empty() && !explicit_passwords.contains(&pwd) {
            explicit_passwords.push(pwd);
        }
    }

    let password_book = if request.use_password_book.unwrap_or(true) {
        load_password_book(store)?
    } else {
        Vec::new()
    };

    let options = ExtractOptions {
        passwords: explicit_passwords,
        extra_password_candidates: password_book,
        extract_nested: request.extract_nested.unwrap_or(true),
        max_nested_depth: request.max_nested_depth.unwrap_or(10),
        delete_nested_archives: request.delete_nested_archives.unwrap_or(true),
        delete_source_after_extract: request.delete_source_after_extract.unwrap_or(false),
        overwrite: request.overwrite.unwrap_or(true),
        ..ExtractOptions::new(
            sanitize_output_dir(Path::new(&request.source_path)),
            sanitize_output_dir(Path::new(&request.output_dir)),
        )
    };

    let result = run_blocking(move || {
        extractor.extract(&options, |progress| {
            on_progress(ExtractProgressEvent {
                task_id: task_id.clone(),
                progress,
            });
        })
    })
    .await??;

    // 记录命中的密码本条目为最近使用
    mark_passwords_used(store, &result.used_password_ids);

    Ok(result)
}

//! 游戏补丁引擎。
//!
//! 导入的补丁存放于 `{install_dir}/_vnbox/patches/{patch_id}`，其目录结构与游戏根目录一一对应：
//!
//! 1. [`stage_patch_source`]：将文件夹 / 压缩包 / 单个文件复制或解压到暂存目录（含嵌套压缩包）；
//! 2. [`detect_patch_roots`]：启发式识别真正的补丁根目录及其在游戏中的挂载点，不确定时交由用户选择；
//! 3. [`commit_patch_candidate`]：按选定方案将补丁内容提交为 `{patch_id}` 目录；
//! 4. [`apply_patch_overlay`]：按补丁层级计算目录树，并把补丁文件链接到游戏原文件位置。

mod detect;
mod overlay;

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use walkdir::WalkDir;

pub use detect::{GameIndex, PatchDetection, PatchRootCandidate, detect_patch_roots};
pub use overlay::{OverlayReport, PatchLayer, apply_patch_overlay};

use crate::error::CoreResult;
use crate::extractor::{
    ArchiveFormat, ExtractError, ExtractOptions, Extractor, PasswordCandidate,
    detect_format_by_magic, is_non_archive_zip_container,
};
pub use crate::save_backup::VNBOX_DIR_NAME;
use crate::save_backup::copy_dir_contents;

const PATCHES_DIR_NAME: &str = "patches";
/// 补丁内嵌套压缩包的最大递归解压层数。
const MAX_NESTED_DEPTH: usize = 3;
/// 补丁内会被视为「嵌套压缩包」继续解压的后缀（不含 `.cab` / `.iso` 等可能是游戏数据的格式）。
const NESTED_ARCHIVE_EXTENSIONS: [&str; 8] = ["zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz"];

/// 游戏补丁根目录：`{install_dir}/_vnbox/patches`。
pub fn patches_root(install_dir: &str) -> CoreResult<PathBuf> {
    let install_dir = install_dir.trim();
    if install_dir.is_empty() {
        return Err("游戏未设置安装目录，无法管理补丁。".into());
    }
    Ok(Path::new(install_dir)
        .join(VNBOX_DIR_NAME)
        .join(PATCHES_DIR_NAME))
}

/// 压缩包内常见的系统垃圾文件 / 目录。
pub(crate) fn is_junk_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    matches!(
        name.as_str(),
        "__macosx" | ".ds_store" | "thumbs.db" | "desktop.ini"
    ) || name.starts_with("._")
}

/// `path` 相对 `root` 的路径（`/` 分隔，保留大小写）；与 `root` 相同时返回 `None`。
pub(crate) fn rel_key(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let segments: Vec<_> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg.to_string_lossy()),
            _ => None,
        })
        .collect();
    (!segments.is_empty()).then(|| segments.join("/"))
}

/// 将 `/` 分隔的安全相对路径拼接到 `base` 下；拒绝非法路径段与盘符/流冒号。
pub(crate) fn join_rel(base: &Path, rel: &str) -> CoreResult<PathBuf> {
    let mut out = base.to_path_buf();
    for seg in rel.split('/').filter(|s| !s.is_empty()) {
        if seg.contains(':') || !crate::util::is_safe_filename(seg) {
            return Err(format!("补丁路径包含非法路径段：{rel}").into());
        }
        out.push(seg);
    }
    Ok(out)
}

fn lowercase_ext(name: &str) -> Option<String> {
    name.rfind('.')
        .filter(|&i| i > 0)
        .map(|i| name[i + 1..].to_ascii_lowercase())
}

/// 顶层导入源是否为压缩包：按已知压缩后缀（含 `*.7z.001` 等分卷）或文件魔数判断，
/// 跳过非压缩包 ZIP 容器（如 `.docx`）及游戏自身数字分块（如 `root.pfs.001`）。
pub fn is_archive_path(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(OsStr::to_string_lossy)
        .unwrap_or_default();
    let ext_lower = lowercase_ext(&name);
    if let Some(ext) = ext_lower.as_deref() {
        if ArchiveFormat::from_extension(ext).is_some() {
            return true;
        }
        if ext.len() >= 3
            && ext.bytes().all(|b| b.is_ascii_digit())
            && let Some((before, _)) = name.rsplit_once('.')
            && lowercase_ext(before)
                .is_some_and(|inner| ArchiveFormat::from_extension(&inner).is_some())
        {
            return true;
        }
    }
    match detect_format_by_magic(path).ok().flatten() {
        Some(ArchiveFormat::Zip) => !ext_lower
            .as_deref()
            .is_some_and(is_non_archive_zip_container),
        Some(_) => true,
        None => false,
    }
}

/// 补丁中的嵌套压缩包：仅按常见压缩后缀判断，且游戏中不存在同名文件（否则视为游戏数据文件原样保留）。
fn is_nested_archive(path: &Path, index: &GameIndex) -> bool {
    let name = path
        .file_name()
        .map(OsStr::to_string_lossy)
        .unwrap_or_default();
    !index.has_file_name(&name)
        && lowercase_ext(&name).is_some_and(|ext| NESTED_ARCHIVE_EXTENSIONS.contains(&ext.as_str()))
}

/// 去除压缩包后缀与分卷标记：`foo.part1.rar` / `foo.7z.001` → `foo`。
fn archive_stem(name: &str) -> String {
    let mut stem = name;
    for _ in 0..2 {
        let Some(i) = stem.rfind('.').filter(|&i| i > 0) else {
            break;
        };
        let ext = stem[i + 1..].to_ascii_lowercase();
        let strip = ArchiveFormat::from_extension(&ext).is_some()
            || ext.bytes().all(|b| b.is_ascii_digit())
            || ext
                .strip_prefix("part")
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
        if !strip {
            break;
        }
        stem = &stem[..i];
    }
    match stem.trim() {
        "" => "archive".to_string(),
        s => s.to_string(),
    }
}

fn unique_dir(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let name = path
        .file_name()
        .map(OsStr::to_string_lossy)
        .unwrap_or_default()
        .into_owned();
    (2..)
        .map(|n| path.with_file_name(format!("{name} ({n})")))
        .find(|p| !p.exists())
        .unwrap_or(path)
}

/// 补丁压缩包解压器：自动尝试密码本，记录命中的密码。
pub struct PatchArchiveExtractor {
    extractor: Result<Extractor, ExtractError>,
    passwords: Vec<PasswordCandidate>,
    pub used_password_ids: Vec<String>,
}

impl PatchArchiveExtractor {
    pub fn new(resource_dir: Option<&Path>, passwords: Vec<PasswordCandidate>) -> Self {
        Self {
            extractor: Extractor::from_resource_dir(resource_dir),
            passwords,
            used_password_ids: Vec::new(),
        }
    }

    /// 解压 `source` 至 `dst`：保留压缩包内原始目录层级（供根目录识别使用），嵌套压缩包由调用方逐层处理。
    fn extract(&mut self, source: &Path, dst: &Path, delete_source: bool) -> CoreResult<()> {
        let extractor = self.extractor.as_ref().map_err(Clone::clone)?;
        let options = ExtractOptions {
            extra_password_candidates: self.passwords.clone(),
            extract_nested: false,
            hoist_single_subdir: false,
            delete_source_after_extract: delete_source,
            ..ExtractOptions::new(source, dst)
        };
        let result = extractor.extract(&options, |_| {}).map_err(|e| {
            let name = source
                .file_name()
                .map(OsStr::to_string_lossy)
                .unwrap_or_default();
            format!("解压补丁压缩包「{name}」失败：{e}")
        })?;
        self.used_password_ids.extend(result.used_password_ids);
        Ok(())
    }
}

/// 将补丁来源（文件夹 / 压缩包 / 单个文件）放入暂存目录 `staging`，并递归解压其中的嵌套压缩包。
/// 文件夹会连同自身目录名一起复制，以便根目录识别利用「同目录名」特征。
pub fn stage_patch_source(
    source: &Path,
    staging: &Path,
    index: &GameIndex,
    extractor: &mut PatchArchiveExtractor,
) -> CoreResult<()> {
    let name = source.file_name().ok_or("无法解析补丁文件名。")?;
    fs::create_dir_all(staging)
        .map_err(|e| format!("创建补丁暂存目录失败（{}）：{e}", staging.display()))?;
    if source.is_dir() {
        if let (Ok(src_canon), Ok(stg_canon)) =
            (fs::canonicalize(source), fs::canonicalize(staging))
            && stg_canon.starts_with(&src_canon)
        {
            return Err("补丁源目录不能包含游戏暂存目录，请重新选择补丁文件夹。".into());
        }
        copy_dir_contents(source, &staging.join(name))?;
    } else if !source.is_file() {
        return Err(format!("补丁来源不存在：{}", source.display()).into());
    } else if is_archive_path(source) {
        extractor.extract(source, staging, false)?;
    } else {
        fs::copy(source, staging.join(name))
            .map_err(|e| format!("复制补丁文件失败（{}）：{e}", source.display()))?;
    }

    for _ in 0..MAX_NESTED_DEPTH {
        let nested: Vec<PathBuf> = WalkDir::new(staging)
            .sort_by_file_name()
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file() && is_nested_archive(e.path(), index))
            .map(walkdir::DirEntry::into_path)
            .collect();
        if nested.is_empty() {
            break;
        }
        for archive in nested {
            // 同组分卷会随首个分卷一并解压并删除
            if !archive.is_file() {
                continue;
            }
            let name = archive
                .file_name()
                .map(OsStr::to_string_lossy)
                .unwrap_or_default();
            let dst = unique_dir(archive.with_file_name(archive_stem(&name)));
            extractor.extract(&archive, &dst, true)?;
        }
    }
    Ok(())
}

fn remove_junk(dir: &Path) {
    let mut junk = Vec::new();
    let mut walker = WalkDir::new(dir).min_depth(1).into_iter();
    while let Some(entry) = walker.next() {
        let Ok(entry) = entry else { continue };
        if is_junk_name(entry.file_name()) {
            if entry.file_type().is_dir() {
                walker.skip_current_dir();
            }
            junk.push(entry.into_path());
        }
    }
    for path in junk {
        let _ = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
    }
}

/// 按选定方案把暂存区中的补丁根目录提交为 `target`（`{patches_root}/{patch_id}`），返回 `(总字节数, 文件数)`。
pub fn commit_patch_candidate(
    staging: &Path,
    candidate: &PatchRootCandidate,
    target: &Path,
) -> CoreResult<(i64, usize)> {
    let source = join_rel(staging, &candidate.root_rel)?;
    if !source.is_dir() {
        return Err("所选补丁根目录已不存在，请重新导入。".into());
    }
    if target.exists() {
        return Err(format!("补丁目录已存在：{}", target.display()).into());
    }
    let dest = join_rel(target, &candidate.mount)?;
    let committed = dest
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::rename(&source, &dest))
        .map_err(|e| format!("提交补丁目录失败（{}）：{e}", dest.display()).into())
        .and_then(|()| {
            for rel in &candidate.excluded {
                let excluded_path = join_rel(&dest, rel)?;
                let _ = fs::remove_file(&excluded_path);
                let mut parent = excluded_path.parent();
                while let Some(dir) = parent {
                    if dir == dest || fs::remove_dir(dir).is_err() {
                        break;
                    }
                    parent = dir.parent();
                }
            }
            remove_junk(target);
            let (size, count) = WalkDir::new(target)
                .into_iter()
                .flatten()
                .filter(|e| e.file_type().is_file())
                .fold((0u64, 0usize), |(size, count), e| {
                    (size + e.metadata().map_or(0, |m| m.len()), count + 1)
                });
            if count == 0 {
                return Err("补丁中没有可应用的文件。".into());
            }
            Ok((i64::try_from(size).unwrap_or(i64::MAX), count))
        });
    if committed.is_err() {
        let _ = fs::remove_dir_all(target);
    }
    committed
}

/// 删除补丁目录（目录名必须为补丁 ID，避免数据库中的异常路径误删外部目录）。
pub fn remove_patch_dir(patches_root: &Path, patch_id: &str) -> CoreResult<()> {
    if !crate::util::is_safe_filename(patch_id) {
        return Ok(());
    }
    let dir = patches_root.join(patch_id);
    match fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(format!("删除补丁目录失败（{}）：{e}", dir.display()).into())
        }
        _ => Ok(()),
    }
}

/// 删除导入暂存目录。
pub fn remove_staging_dir(staging: &Path) {
    let _ = fs::remove_dir_all(staging);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::{generate_id, hidden_command, resolve_resource_file};

    #[test]
    fn archive_stem_strips_volume_suffixes() {
        assert_eq!(archive_stem("汉化补丁.part1.rar"), "汉化补丁");
        assert_eq!(archive_stem("patch.7z.001"), "patch");
        assert_eq!(archive_stem("v1.2补丁.zip"), "v1.2补丁");
    }

    #[test]
    fn is_archive_path_skips_game_numbered_chunks_and_rejects_self_contained_staging() {
        let temp = std::env::temp_dir().join(generate_id("vnbox-patch-guard"));
        let install = temp.join("Game");
        fs::create_dir_all(&install).unwrap();

        let pfs_chunk = install.join("root.pfs.001");
        fs::write(&pfs_chunk, b"artemis-binary-chunk").unwrap();
        assert!(!is_archive_path(&pfs_chunk));

        let split_7z = install.join("patch.7z.001");
        fs::write(&split_7z, b"placeholder").unwrap();
        assert!(is_archive_path(&split_7z));

        let staging = install.join(VNBOX_DIR_NAME).join("patches").join(".tmp-p");
        let index = GameIndex::scan(&install, None);
        let mut extractor = PatchArchiveExtractor::new(None, Vec::new());
        let err = stage_patch_source(&install, &staging, &index, &mut extractor).unwrap_err();
        assert!(err.into_message().contains("不能包含游戏暂存目录"));

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn stage_detect_and_commit_nested_archive_patch() {
        let temp = std::env::temp_dir().join(generate_id("vnbox-patch-import"));
        let install = temp.join("Game");
        for (rel, content) in [("Game.exe", "exe"), ("data/scenario.xp3", "orig")] {
            let path = install.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        // 外层：readme + 内层压缩包；内层：Game/data/scenario.xp3 + __MACOSX 垃圾
        let inner_src = temp.join("inner");
        let payload = inner_src.join("Game").join("data");
        fs::create_dir_all(&payload).unwrap();
        fs::write(payload.join("scenario.xp3"), "patched").unwrap();
        fs::create_dir_all(inner_src.join("__MACOSX")).unwrap();
        fs::write(inner_src.join("__MACOSX").join("._x"), "junk").unwrap();
        let seven_zip = resolve_resource_file(None, &["7z"], "7z.exe").unwrap();
        let outer_src = temp.join("outer");
        fs::create_dir_all(&outer_src).unwrap();
        fs::write(outer_src.join("说明.txt"), "readme").unwrap();
        let pack = |archive: &Path, dir: &Path| {
            let status = hidden_command(&seven_zip)
                .arg("a")
                .arg(archive)
                .arg(dir.join("*"))
                .output()
                .unwrap()
                .status;
            assert!(status.success());
        };
        pack(&outer_src.join("data.zip"), &inner_src);
        let outer = temp.join("汉化补丁.7z");
        pack(&outer, &outer_src);

        let root = patches_root(&install.to_string_lossy()).unwrap();
        let staging = root.join(".tmp-p1");
        let index = GameIndex::scan(&install, Some("Game.exe"));
        let mut extractor = PatchArchiveExtractor::new(None, Vec::new());
        stage_patch_source(&outer, &staging, &index, &mut extractor).unwrap();

        let detection = detect_patch_roots(&staging, &index);
        assert!(!detection.ambiguous, "{detection:#?}");
        let best = &detection.candidates[0];
        assert_eq!(
            (best.root_rel.as_str(), best.mount.as_str()),
            ("data/Game", "")
        );

        let target = root.join("p1");
        let (size, count) = commit_patch_candidate(&staging, best, &target).unwrap();
        remove_staging_dir(&staging);
        assert_eq!((size, count), (7, 1));
        assert_eq!(
            fs::read_to_string(target.join("data").join("scenario.xp3")).unwrap(),
            "patched"
        );

        apply_patch_overlay(
            &install,
            &root,
            &[PatchLayer {
                id: "p1".into(),
                dir: target,
            }],
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(install.join("data").join("scenario.xp3")).unwrap(),
            "patched"
        );
        assert_eq!(
            fs::read_to_string(install.join("data").join("scenario.xp3.bak")).unwrap(),
            "orig"
        );
        let _ = fs::remove_dir_all(&temp);
    }
}

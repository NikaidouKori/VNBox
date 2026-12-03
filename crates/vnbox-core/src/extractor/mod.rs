mod detector;
mod error;
mod nested;
mod password;
mod paths;
mod seven_zip;
mod types;
mod volume;

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path};

pub(crate) use detector::is_non_archive_zip_container;
pub use detector::{ArchiveFormat, detect_format_by_magic};
pub use error::ExtractError;
pub use password::PasswordCandidate;
pub use paths::{ensure_output_dir, has_existing_root, sanitize_output_dir};
pub use types::{
    ArchiveInspection, ExtractOptions, ExtractProgress, ExtractResult, ExtractStage,
    ExtractedLayerRecord,
};
pub use volume::VolumeKind;

use nested::HeldNestedGroup;
use password::build_password_candidates;
use paths::{file_name_string, hoist_single_subdir};
use seven_zip::{ArchiveListing, SevenZipClient};
use volume::{
    ArchiveGroup, StagedArchive, analyze_archive_path, canonicalize_or_self,
    discover_archives_in_dir,
};

/// 解压引擎主入口。
#[derive(Debug, Clone)]
pub struct Extractor {
    client: SevenZipClient,
}

impl Extractor {
    pub fn from_resource_dir(resource_dir: Option<&Path>) -> Result<Self, ExtractError> {
        Ok(Self {
            client: SevenZipClient::from_resource_dir(resource_dir)?,
        })
    }

    pub fn seven_zip_path(&self) -> &Path {
        self.client.exe_path()
    }

    /// 预检压缩包：识别真实格式、分卷集合、缺失分卷、后缀伪装与是否加密。
    pub fn inspect(&self, source_path: &Path) -> Result<ArchiveInspection, ExtractError> {
        let group = analyze_archive_path(source_path)?;
        let mut is_multivolume = group.is_multivolume();
        let mut listing = None;

        if group.missing_parts.is_empty() {
            let fallback_dir = source_path.parent().unwrap_or_else(|| Path::new("."));
            let staged = StagedArchive::prepare(&group, fallback_dir)?;
            listing = self
                .client
                .list(&staged.entry_path, None, group.format_hint())
                .ok();
        }
        if let Some(l) = &listing {
            is_multivolume |= l.is_multivolume;
        }

        Ok(ArchiveInspection {
            entry_path: group.entry_path.display().to_string(),
            all_parts: group
                .all_parts
                .iter()
                .map(|p| p.display().to_string())
                .collect(),
            detected_format: group.detected_format,
            volume_kind: group.volume_kind,
            is_multivolume,
            is_disguised: group.is_disguised,
            is_encrypted: listing.as_ref().is_some_and(ArchiveListing::is_encrypted),
            header_encrypted: listing.as_ref().is_some_and(|l| l.header_encrypted),
            missing_parts: group.missing_parts,
            entry_count: listing
                .as_ref()
                .filter(|l| !l.header_encrypted)
                .map(|l| l.entries.len()),
        })
    }

    /// 执行完整解压流程：支持分卷压缩、后缀更改、指定密码/密码本回退与嵌套压缩递归解压。
    pub fn extract<F>(
        &self,
        options: &ExtractOptions,
        on_progress: F,
    ) -> Result<ExtractResult, ExtractError>
    where
        F: FnMut(ExtractProgress),
    {
        let top_group = analyze_archive_path(&options.source_path)?;
        top_group.ensure_complete(false)?;
        let output_dir = ensure_output_dir(&options.output_dir)?;

        let mut run = ExtractRun {
            client: &self.client,
            options,
            remembered_passwords: Vec::new(),
            used_password_ids: Vec::new(),
            on_progress,
        };

        // 1. 解压最外层压缩包
        let mut layers =
            vec![run.extract_group(&top_group, &output_dir, 0, ExtractStage::Extracting)?];

        // 2. 递归处理嵌套压缩包
        if options.extract_nested {
            run.extract_nested(&output_dir, &mut layers)?;
        }

        // 3. 若解压目录下仅包含单个子文件夹，将其内容提升至解压目录
        if options.hoist_single_subdir {
            hoist_single_subdir(&output_dir)?;
        }

        // 4. 如配置了删除最外层源文件，在全部成功后清理
        if options.delete_source_after_extract {
            for part in &top_group.all_parts {
                let _ = fs::remove_file(part);
            }
        }

        (run.on_progress)(ExtractProgress {
            stage: ExtractStage::Completed,
            depth: 0,
            archive_name: file_name_string(&top_group.entry_path),
            percent: 100,
            current_file: None,
        });

        Ok(ExtractResult {
            output_dir: output_dir.display().to_string(),
            nested_extracted_count: layers.len() - 1,
            layers,
            used_password_ids: run.used_password_ids,
        })
    }
}

/// 当前正在处理的压缩包层（用于生成进度事件）。
struct Layer<'a> {
    depth: usize,
    stage: ExtractStage,
    name: &'a str,
}

impl Layer<'_> {
    fn progress(
        &self,
        stage: ExtractStage,
        percent: u8,
        current_file: Option<String>,
    ) -> ExtractProgress {
        ExtractProgress {
            stage,
            depth: self.depth,
            archive_name: self.name.to_string(),
            percent,
            current_file,
        }
    }
}

/// 单次解压任务的运行上下文。
struct ExtractRun<'a, F> {
    client: &'a SevenZipClient,
    options: &'a ExtractOptions,
    /// 记录已成功解密过的密码，便于嵌套压缩包优先复用外层密码
    remembered_passwords: Vec<PasswordCandidate>,
    used_password_ids: Vec<String>,
    on_progress: F,
}

impl<F: FnMut(ExtractProgress)> ExtractRun<'_, F> {
    fn extract_nested(
        &mut self,
        output_dir: &Path,
        layers: &mut Vec<ExtractedLayerRecord>,
    ) -> Result<(), ExtractError> {
        let mut attempted_paths = HashSet::new();

        for depth in 1..=self.options.max_nested_depth {
            let nested_groups = discover_archives_in_dir(output_dir, &attempted_paths);
            if nested_groups.is_empty() {
                break;
            }

            for nested_group in nested_groups {
                nested_group.ensure_complete(true)?;
                let target_dir = nested_group
                    .entry_path
                    .parent()
                    .unwrap_or(output_dir)
                    .to_path_buf();

                // 先将嵌套压缩包（及其所有分卷）移到临时隔离目录再解压回原目录，
                // 避免解压出同名文件产生冲突，并在失败时能够无损回滚。
                let held = HeldNestedGroup::move_aside(&nested_group, &target_dir)?;
                let extracted = self.extract_group(
                    &held.relocated_group,
                    &target_dir,
                    depth,
                    ExtractStage::ExtractingNested,
                );
                let mut record = match extracted {
                    Ok(record) => record,
                    Err(err) => {
                        let _ = held.restore();
                        return Err(err);
                    }
                };

                // 保留原始相对/绝对路径供报告展示
                record.archive_path = nested_group.entry_path.display().to_string();
                layers.push(record);

                if self.options.delete_nested_archives {
                    held.discard();
                } else {
                    held.restore()?;
                    attempted_paths.extend(
                        nested_group
                            .all_parts
                            .iter()
                            .map(|p| canonicalize_or_self(p)),
                    );
                }
            }
        }
        Ok(())
    }

    fn extract_group(
        &mut self,
        group: &ArchiveGroup,
        output_dir: &Path,
        depth: usize,
        stage: ExtractStage,
    ) -> Result<ExtractedLayerRecord, ExtractError> {
        let name = file_name_string(&group.entry_path);
        let layer = Layer {
            depth,
            stage,
            name: &name,
        };
        (self.on_progress)(layer.progress(ExtractStage::Inspecting, 0, None));

        let staged = StagedArchive::prepare(group, output_dir)?;
        let entry = staged.entry_path.as_path();
        let format_hint = group.format_hint();

        // 先无密码探查是否加密
        let listing = self.client.list(entry, None, format_hint)?;
        let (mut password, decrypted_listing) = if listing.is_encrypted() {
            let (pwd, decrypted) = self.resolve_password(entry, &listing, format_hint)?;
            (Some(pwd), decrypted)
        } else {
            (None, None)
        };

        // 解压前校验压缩包条目路径及链接目标安全性，防止 Zip Slip（`..`、绝对路径、逃逸符号/硬链接等）
        if let Some(decrypted) = decrypted_listing.as_ref() {
            validate_archive_entries(decrypted)?;
        } else {
            validate_archive_entries(&listing)?;
        }

        match self.run_7z_extract(entry, output_dir, password.as_ref(), format_hint, &layer) {
            // 若未加密探测结果有误（某些格式仅在解压阶段暴露加密），兜底再走一次密码候选集
            Err(ExtractError::WrongPassword) if password.is_none() => {
                let forced = ArchiveListing {
                    header_encrypted: false,
                    has_encrypted_entries: true,
                    ..listing
                };
                let (matched, decrypted) = self.resolve_password(entry, &forced, format_hint)?;
                if let Some(decrypted) = decrypted.as_ref() {
                    validate_archive_entries(decrypted)?;
                } else if forced.entries.is_empty() {
                    let decrypted =
                        self.client
                            .list(entry, Some(&matched.password), format_hint)?;
                    validate_archive_entries(&decrypted)?;
                }
                self.run_7z_extract(entry, output_dir, Some(&matched), format_hint, &layer)?;
                password = Some(matched);
            }
            result => result?,
        }

        let record = ExtractedLayerRecord::new(group, depth, password.as_ref());
        if let Some(id) = &record.used_password_id
            && !self.used_password_ids.contains(id)
        {
            self.used_password_ids.push(id.clone());
        }
        Ok(record)
    }

    fn run_7z_extract(
        &mut self,
        entry: &Path,
        output_dir: &Path,
        password: Option<&PasswordCandidate>,
        format_hint: Option<&str>,
        layer: &Layer,
    ) -> Result<(), ExtractError> {
        let on_progress = &mut self.on_progress;
        self.client.extract(
            entry,
            output_dir,
            password.map(|p| p.password.as_str()),
            format_hint,
            self.options.overwrite,
            |percent, current_file| on_progress(layer.progress(layer.stage, percent, current_file)),
        )
    }

    /// 依次快速验证候选密码，返回第一个可用的密码以及（对头部加密包）已解密的条目列表。
    fn resolve_password(
        &mut self,
        entry: &Path,
        listing: &ArchiveListing,
        format_hint: Option<&str>,
    ) -> Result<(PasswordCandidate, Option<ArchiveListing>), ExtractError> {
        let candidates = build_password_candidates(
            &self.options.passwords,
            &self.remembered_passwords,
            &self.options.extra_password_candidates,
        );

        for candidate in candidates {
            match self
                .client
                .verify_password(entry, listing, format_hint, &candidate.password)
            {
                Ok(decrypted) => {
                    // 记录成功密码以便内层嵌套优先尝试
                    if !self
                        .remembered_passwords
                        .iter()
                        .any(|p| p.password == candidate.password)
                    {
                        self.remembered_passwords.insert(0, candidate.clone());
                    }
                    return Ok((candidate, decrypted));
                }
                Err(ExtractError::WrongPassword) => continue,
                Err(other) => return Err(other),
            }
        }
        Err(ExtractError::WrongPassword)
    }
}

fn has_unsafe_path_prefix_or_nul(raw: &str) -> bool {
    raw.contains('\0')
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || raw.split(['/', '\\']).any(|seg| {
            let bytes = seg.as_bytes();
            bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
        })
        || Path::new(raw)
            .components()
            .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
}

fn is_safe_archive_entry_path(raw: &str) -> bool {
    if raw.is_empty() {
        return true;
    }
    if has_unsafe_path_prefix_or_nul(raw) {
        return false;
    }
    !raw.split(['/', '\\']).any(|seg| seg == "..")
}

/// 校验压缩包内符号链接的目标不会逃逸出解压根目录（不允许绝对路径、盘符前缀或上溯超过条目父目录深度）。
fn is_safe_symlink_target(entry_path: &str, target: &str) -> bool {
    if target.is_empty() {
        return true;
    }
    if has_unsafe_path_prefix_or_nul(target) {
        return false;
    }
    let entry_segments: Vec<&str> = entry_path
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    // 符号链接目标相对于链接所在目录解析，因此初始深度为父目录段数
    let mut depth = entry_segments.len().saturating_sub(1);
    for seg in target.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => depth += 1,
        }
    }
    true
}

fn validate_archive_entries(listing: &ArchiveListing) -> Result<(), ExtractError> {
    for entry in &listing.entries {
        if !is_safe_archive_entry_path(&entry.path) {
            return Err(ExtractError::InvalidArchive(format!(
                "压缩包包含不安全的条目路径: {}",
                entry.path
            )));
        }
        if let Some(link) = entry.hard_link.as_deref()
            && !is_safe_archive_entry_path(link)
        {
            return Err(ExtractError::InvalidArchive(format!(
                "压缩包包含不安全的硬链接目标 ({} -> {link})",
                entry.path
            )));
        }
        if let Some(link) = entry.symbolic_link.as_deref()
            && !is_safe_symlink_target(&entry.path, link)
        {
            return Err(ExtractError::InvalidArchive(format!(
                "压缩包包含不安全的符号链接目标 ({} -> {link})",
                entry.path
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod entry_path_tests {
    use super::{is_safe_archive_entry_path, is_safe_symlink_target};

    #[test]
    fn rejects_zip_slip_and_allows_normal_paths() {
        assert!(is_safe_archive_entry_path(""));
        assert!(is_safe_archive_entry_path("game/data/script.ks"));
        assert!(is_safe_archive_entry_path(r"千恋＊万花\Game.exe"));
        assert!(is_safe_archive_entry_path("./readme.txt"));

        assert!(!is_safe_archive_entry_path("../evil.exe"));
        assert!(!is_safe_archive_entry_path(r"foo\..\..\evil.exe"));
        assert!(!is_safe_archive_entry_path("/etc/passwd"));
        assert!(!is_safe_archive_entry_path(r"\Windows\System32\x.dll"));
        assert!(!is_safe_archive_entry_path(r"C:\evil.exe"));
        assert!(!is_safe_archive_entry_path("D:evil.exe"));
        assert!(!is_safe_archive_entry_path(r"\\server\share\a.txt"));
        assert!(!is_safe_archive_entry_path("a\0b.txt"));
    }

    #[test]
    fn rejects_escaping_symlink_targets() {
        assert!(is_safe_symlink_target("a/b/link", "../sibling.txt"));
        assert!(is_safe_symlink_target("a/b/link", "../../root.txt"));
        assert!(!is_safe_symlink_target("a/b/link", "../../../outside.txt"));
        assert!(!is_safe_symlink_target("link", "../outside.txt"));
        assert!(!is_safe_symlink_target("a/link", r"C:\Windows\System32"));
        assert!(!is_safe_symlink_target("a/link", "/etc/passwd"));
    }
}

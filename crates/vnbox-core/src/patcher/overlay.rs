//! 补丁叠层：按层级计算目标目录树，并以链接方式把补丁文件接入游戏目录。
//!
//! - 已启用补丁按优先级从高到低合并，同一相对路径（忽略大小写）取最高层补丁的文件；
//! - 游戏原文件重命名为 `{文件名}.bak`（被占用时依次尝试 `{文件名}.1.bak`…），补丁文件以硬链接放置到原位置
//!   （补丁位于同卷的 `_vnbox/patches` 下，无需管理员权限），文件系统不支持硬链接时回退为复制；
//! - 已应用状态记录在 `_vnbox/patches/overlay.json`，每次同步都与目标树对账，仅对差异部分撤销 / 重新链接；
//!   全部禁用时还原所有备份并清理为补丁新建的空目录。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use super::{VNBOX_DIR_NAME, join_rel, rel_key};
use crate::error::CoreResult;

const MANIFEST_FILE: &str = "overlay.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppliedFile {
    /// 相对安装目录的路径（`/` 分隔，保留首次应用时的大小写）。
    path: String,
    patch_id: String,
    /// 原文件被重命名后的备份文件名（与原文件同目录）。
    backup: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    /// 小写相对路径 → 已应用的补丁文件。
    #[serde(default)]
    files: BTreeMap<String, AppliedFile>,
    /// 为放置补丁文件而新建的游戏子目录（相对路径）。
    #[serde(default)]
    created_dirs: BTreeSet<String>,
}

impl Manifest {
    fn load(path: &Path) -> CoreResult<Self> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("补丁叠层清单已损坏（{}）：{e}", path.display()).into()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("读取补丁叠层清单失败（{}）：{e}", path.display()).into()),
        }
    }

    fn save(&self, path: &Path) -> CoreResult<()> {
        if self.files.is_empty() && self.created_dirs.is_empty() {
            return match fs::remove_file(path) {
                Err(e) if e.kind() != ErrorKind::NotFound => {
                    Err(format!("清理补丁叠层清单失败（{}）：{e}", path.display()).into())
                }
                _ => Ok(()),
            };
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建补丁目录失败（{}）：{e}", parent.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_vec_pretty(self)?;
        fs::write(&tmp, json)
            .and_then(|()| fs::rename(&tmp, path))
            .map_err(|e| format!("写入补丁叠层清单失败（{}）：{e}", path.display()).into())
    }
}

/// 一层已启用的补丁（调用方按优先级从高到低传入）。
#[derive(Debug, Clone)]
pub struct PatchLayer {
    pub id: String,
    pub dir: PathBuf,
}

/// 一次叠层同步的结果统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayReport {
    /// 同步后由补丁接管的游戏文件数。
    pub active_files: usize,
    /// 本次新链接（或切换来源补丁）的文件数。
    pub linked: usize,
    /// 本次还原为原始状态的文件数。
    pub restored: usize,
    /// 因文件系统不支持硬链接而改为复制的文件数。
    pub copied: usize,
}

struct Desired {
    path: String,
    patch_id: String,
    source: PathBuf,
}

/// 合并各层补丁得到目标目录树：小写相对路径 → 最高优先级补丁中的文件。
fn collect_tree(layers: &[PatchLayer]) -> BTreeMap<String, Desired> {
    let mut tree = BTreeMap::new();
    for layer in layers {
        let walker = WalkDir::new(&layer.dir)
            .min_depth(1)
            .into_iter()
            .filter_entry(|e| {
                !(e.depth() == 1 && e.file_name().eq_ignore_ascii_case(VNBOX_DIR_NAME))
            });
        for entry in walker.flatten().filter(|e| e.file_type().is_file()) {
            let Some(path) = rel_key(&layer.dir, entry.path()) else {
                continue;
            };
            tree.entry(path.to_lowercase()).or_insert_with(|| Desired {
                path,
                patch_id: layer.id.clone(),
                source: entry.into_path(),
            });
        }
    }
    tree
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// 删除文件（不存在视为成功）；只读文件先清除只读属性再重试。
fn remove_file_if_exists(path: &Path) -> CoreResult<()> {
    let err = match fs::remove_file(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => e,
    };
    if err.kind() == ErrorKind::PermissionDenied
        && let Ok(meta) = fs::metadata(path)
        && meta.permissions().readonly()
    {
        let mut perms = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        if fs::set_permissions(path, perms).is_ok() && fs::remove_file(path).is_ok() {
            return Ok(());
        }
    }
    Err(format!(
        "移除补丁文件失败（{}，可能正被游戏占用）：{err}",
        path.display()
    )
    .into())
}

/// 为 `target` 选择一个未被占用的备份文件名：优先 `{文件名}.bak`。
fn free_backup_name(target: &Path) -> Option<String> {
    let name = target.file_name()?.to_string_lossy().into_owned();
    (0..100)
        .map(|n| match n {
            0 => format!("{name}.bak"),
            n => format!("{name}.{n}.bak"),
        })
        .find(|candidate| !exists(&target.with_file_name(candidate)))
}

struct Overlay<'a> {
    install_dir: &'a Path,
    manifest: &'a mut Manifest,
    report: OverlayReport,
}

impl Overlay<'_> {
    fn reconcile(&mut self, desired: &BTreeMap<String, Desired>) -> CoreResult<()> {
        let stale: Vec<String> = self
            .manifest
            .files
            .keys()
            .filter(|key| !desired.contains_key(*key))
            .cloned()
            .collect();
        for key in stale {
            self.restore(&key)?;
        }
        for (key, want) in desired {
            self.link(key, want)?;
        }
        Ok(())
    }

    /// 撤销单个补丁文件：移除链接并把备份改回原文件名。
    fn restore(&mut self, key: &str) -> CoreResult<()> {
        let Some(applied) = self.manifest.files.get(key) else {
            return Ok(());
        };
        let target = join_rel(self.install_dir, &applied.path)?;
        let backup_path = match &applied.backup {
            Some(backup) => {
                if !crate::util::is_safe_filename(backup) || backup.contains(':') {
                    return Err(format!("补丁叠层清单中的备份文件名无效：{backup}").into());
                }
                Some(target.with_file_name(backup))
            }
            None => None,
        };
        remove_file_if_exists(&target)?;
        if let Some(backup) = backup_path
            && exists(&backup)
        {
            fs::rename(&backup, &target)
                .map_err(|e| format!("还原原文件失败（{}）：{e}", backup.display()))?;
        }
        self.manifest.files.remove(key);
        self.report.restored += 1;
        Ok(())
    }

    fn link(&mut self, key: &str, want: &Desired) -> CoreResult<()> {
        if let Some(applied) = self.manifest.files.get(key) {
            let target = join_rel(self.install_dir, &applied.path)?;
            if applied.patch_id == want.patch_id && exists(&target) {
                return Ok(());
            }
            // 来源补丁变化或链接被外部删除：备份保持不变，磁盘替换成功后再更新清单
            remove_file_if_exists(&target)?;
            self.place(&want.source, &target)?;
            if let Some(applied) = self.manifest.files.get_mut(key) {
                applied.patch_id.clone_from(&want.patch_id);
            }
            return Ok(());
        }

        let target = join_rel(self.install_dir, &want.path)?;
        self.ensure_parent_dirs(&want.path)?;
        let backup = match fs::symlink_metadata(&target) {
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => {
                return Err(
                    format!("读取游戏目标文件信息失败（{}）：{e}", target.display()).into(),
                );
            }
            Ok(meta) if meta.is_dir() => {
                return Err(
                    format!("补丁文件与游戏目录同名冲突，无法应用：{}", target.display()).into(),
                );
            }
            Ok(_) => {
                let name = free_backup_name(&target)
                    .ok_or_else(|| format!("无法为原文件分配备份文件名：{}", target.display()))?;
                fs::rename(&target, target.with_file_name(&name)).map_err(|e| {
                    format!(
                        "备份原文件失败（{}，可能正被游戏占用）：{e}",
                        target.display()
                    )
                })?;
                Some(name)
            }
        };
        if let Err(err) = self.place(&want.source, &target) {
            if let Some(name) = &backup {
                let _ = fs::rename(target.with_file_name(name), &target);
            }
            return Err(err);
        }
        self.manifest.files.insert(
            key.to_string(),
            AppliedFile {
                path: want.path.clone(),
                patch_id: want.patch_id.clone(),
                backup,
            },
        );
        Ok(())
    }

    /// 以硬链接放置补丁文件，失败时回退为复制。
    fn place(&mut self, source: &Path, target: &Path) -> CoreResult<()> {
        if let Err(link_err) = fs::hard_link(source, target) {
            fs::copy(source, target).map_err(|e| {
                format!(
                    "链接补丁文件失败（{}）：{link_err}；复制亦失败：{e}",
                    target.display()
                )
            })?;
            self.report.copied += 1;
        }
        self.report.linked += 1;
        Ok(())
    }

    fn ensure_parent_dirs(&mut self, rel: &str) -> CoreResult<()> {
        let Some((parent, _)) = rel.rsplit_once('/') else {
            return Ok(());
        };
        let mut current = String::new();
        for segment in parent.split('/') {
            if !current.is_empty() {
                current.push('/');
            }
            current.push_str(segment);
            let dir = join_rel(self.install_dir, &current)?;
            match fs::symlink_metadata(&dir) {
                Ok(meta) if meta.is_dir() || crate::save_backup::is_dir_link(&dir) => {}
                Ok(_) => {
                    return Err(
                        format!("补丁目录与游戏文件同名冲突，无法应用：{}", dir.display()).into(),
                    );
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    fs::create_dir(&dir)
                        .map_err(|e| format!("创建补丁目录失败（{}）：{e}", dir.display()))?;
                    self.manifest.created_dirs.insert(current.clone());
                }
                Err(e) => {
                    return Err(format!("读取补丁目录信息失败（{}）：{e}", dir.display()).into());
                }
            }
        }
        Ok(())
    }

    /// 由深至浅删除为补丁新建、且已不再包含任何文件的目录。
    fn prune_created_dirs(&mut self) {
        let mut dirs: Vec<String> = self.manifest.created_dirs.iter().cloned().collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
        for dir in dirs {
            let Ok(path) = join_rel(self.install_dir, &dir) else {
                self.manifest.created_dirs.remove(&dir);
                continue;
            };
            match fs::remove_dir(path) {
                Err(e) if e.kind() != ErrorKind::NotFound => {}
                _ => {
                    self.manifest.created_dirs.remove(&dir);
                }
            }
        }
    }
}

/// 将游戏目录同步为 `layers`（优先级从高到低）叠加后的状态；`layers` 为空时完全还原游戏原始文件。
/// 即使中途失败，已完成的操作也会写回清单，下次同步可继续对账。
pub fn apply_patch_overlay(
    install_dir: &Path,
    patches_root: &Path,
    layers: &[PatchLayer],
) -> CoreResult<OverlayReport> {
    if !install_dir.is_dir() {
        return Err(format!(
            "游戏安装目录不存在，无法应用补丁：{}",
            install_dir.display()
        )
        .into());
    }
    let manifest_path = patches_root.join(MANIFEST_FILE);
    let mut manifest = Manifest::load(&manifest_path)?;
    let desired = collect_tree(layers);
    let mut overlay = Overlay {
        install_dir,
        manifest: &mut manifest,
        report: OverlayReport::default(),
    };
    let result = overlay.reconcile(&desired);
    overlay.prune_created_dirs();
    let report = overlay.report;
    let saved = manifest.save(&manifest_path);
    result?;
    saved?;
    Ok(OverlayReport {
        active_files: manifest.files.len(),
        ..report
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::generate_id;

    struct Temp(PathBuf);

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn layered_overlay_links_backs_up_and_restores() {
        let temp = Temp(std::env::temp_dir().join(generate_id("vnbox-overlay")));
        let install = temp.0.join("Game");
        let root = install.join(VNBOX_DIR_NAME).join("patches");
        write(&install.join("data.xp3"), "orig-data");
        write(&install.join("Game.exe"), "orig-exe");
        write(&install.join("data").join("keep.xp3"), "keep");

        let low = PatchLayer {
            id: "p-low".into(),
            dir: root.join("p-low"),
        };
        let high = PatchLayer {
            id: "p-high".into(),
            dir: root.join("p-high"),
        };
        write(&low.dir.join("DATA.xp3"), "low-data");
        write(&low.dir.join("fonts").join("cn.ttf"), "font");
        write(&high.dir.join("data.xp3"), "high-data");
        write(&high.dir.join("Game.exe"), "high-exe");

        let report = apply_patch_overlay(&install, &root, &[high.clone(), low.clone()]).unwrap();
        assert_eq!(
            (report.active_files, report.linked, report.copied),
            (3, 3, 0)
        );
        assert_eq!(read(&install.join("data.xp3")), "high-data");
        assert_eq!(read(&install.join("data.xp3.bak")), "orig-data");
        assert_eq!(read(&install.join("Game.exe.bak")), "orig-exe");
        assert_eq!(read(&install.join("fonts").join("cn.ttf")), "font");

        // 再次同步无变化
        let again = apply_patch_overlay(&install, &root, &[high.clone(), low.clone()]).unwrap();
        assert_eq!((again.linked, again.restored), (0, 0));

        // 调整层级：低层补丁置顶后 data.xp3 切换来源，备份保持不变
        apply_patch_overlay(&install, &root, &[low.clone(), high.clone()]).unwrap();
        assert_eq!(read(&install.join("data.xp3")), "low-data");
        assert_eq!(read(&install.join("data.xp3.bak")), "orig-data");
        assert_eq!(read(&install.join("Game.exe")), "high-exe");

        // 仅保留高层补丁：字体文件与新建目录被清理
        apply_patch_overlay(&install, &root, std::slice::from_ref(&high)).unwrap();
        assert!(!install.join("fonts").exists());
        assert_eq!(read(&install.join("data.xp3")), "high-data");

        // 全部禁用：完全还原
        let report = apply_patch_overlay(&install, &root, &[]).unwrap();
        assert_eq!(report.active_files, 0);
        assert_eq!(read(&install.join("data.xp3")), "orig-data");
        assert_eq!(read(&install.join("Game.exe")), "orig-exe");
        assert!(!install.join("data.xp3.bak").exists());
        assert!(!root.join(MANIFEST_FILE).exists());
        assert_eq!(read(&install.join("data").join("keep.xp3")), "keep");
    }

    #[test]
    fn existing_bak_file_is_not_overwritten() {
        let temp = Temp(std::env::temp_dir().join(generate_id("vnbox-overlay-bak")));
        let install = temp.0.join("Game");
        let root = install.join(VNBOX_DIR_NAME).join("patches");
        write(&install.join("cfg.ini"), "orig");
        write(&install.join("cfg.ini.bak"), "game-own-bak");
        let layer = PatchLayer {
            id: "p".into(),
            dir: root.join("p"),
        };
        write(&layer.dir.join("cfg.ini"), "patched");

        apply_patch_overlay(&install, &root, std::slice::from_ref(&layer)).unwrap();
        assert_eq!(read(&install.join("cfg.ini")), "patched");
        assert_eq!(read(&install.join("cfg.ini.bak")), "game-own-bak");
        assert_eq!(read(&install.join("cfg.ini.1.bak")), "orig");

        apply_patch_overlay(&install, &root, &[]).unwrap();
        assert_eq!(read(&install.join("cfg.ini")), "orig");
        assert!(!install.join("cfg.ini.1.bak").exists());
    }
}

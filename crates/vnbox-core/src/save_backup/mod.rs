//! 游戏存档备份与链接还原引擎。
//!
//! 每次备份拷贝得到的独立存档目录快照位于 `{install_dir}/_vnbox/saves/{save_id}`；
//! 还原某个存档位时，将游戏原始存档目录链接到该快照目录。

mod link;

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub(crate) use link::path_key;
use link::{
    clean_absolute_path, create_dir_link, paths_equal, paths_overlap, read_dir_link_target,
};
pub use link::{is_dir_link, remove_dir_link};

use crate::error::CoreResult;
use crate::util::{generate_id, hidden_command, resolve_resource_file};

/// 安装目录下 VNBox 专用的数据目录名（存档扫描会跳过它）。
pub const VNBOX_DIR_NAME: &str = "_vnbox";
const SAVES_DIR_NAME: &str = "saves";
const ARCHIVE_EXTENSIONS: [&str; 8] = ["zip", "7z", "rar", "tar", "tgz", "gz", "xz", "bz2"];

/// 游戏存档快照根目录：`{install_dir}/_vnbox/saves`。
pub fn saves_root(install_dir: &str) -> CoreResult<PathBuf> {
    let install_dir = install_dir.trim();
    if install_dir.is_empty() {
        return Err("游戏未设置安装目录，无法管理存档快照。".into());
    }
    Ok(Path::new(install_dir)
        .join(VNBOX_DIR_NAME)
        .join(SAVES_DIR_NAME))
}

/// 原存档目录不能与快照目录重叠（如把游戏根目录当作存档目录），否则拷贝会自我嵌套、链接还原会误删快照。
fn ensure_separate(orig_save_dir: &Path, snapshot_dir: &Path) -> CoreResult<()> {
    if paths_overlap(orig_save_dir, snapshot_dir) {
        return Err(format!(
            "游戏存档目录不能与存档快照目录（{}）重叠或相互包含。",
            snapshot_dir.display()
        )
        .into());
    }
    Ok(())
}

/// 递归复制目录内的常规文件与子目录；目录链接的类型既非文件也非目录，会被跳过以防循环。
pub(crate) fn copy_dir_contents(src: &Path, dst: &Path) -> CoreResult<()> {
    fs::create_dir_all(dst).map_err(|e| format!("创建目录失败（{}）：{e}", dst.display()))?;
    let entries =
        fs::read_dir(src).map_err(|e| format!("读取目录失败（{}）：{e}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("遍历目录项失败：{e}"))?;
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let file_type = entry
            .file_type()
            .map_err(|e| format!("读取文件类型失败（{}）：{e}", from.display()))?;
        if file_type.is_dir() {
            copy_dir_contents(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to).map_err(|e| format!("复制文件失败（{}）：{e}", from.display()))?;
        }
    }
    Ok(())
}

fn dir_size_bytes(path: &Path) -> u64 {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(t) if t.is_dir() => dir_size_bytes(&entry.path()),
            Ok(t) if t.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

fn is_archive_file(path: &Path) -> bool {
    path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
        ARCHIVE_EXTENSIONS
            .iter()
            .any(|a| a.eq_ignore_ascii_case(ext))
    })
}

fn extract_archive_with_7z(seven_zip: &Path, archive: &Path, dst: &Path) -> CoreResult<()> {
    let output = hidden_command(seven_zip)
        .args(["x", "-sccUTF-8", "-y", "-aoa", "-p"])
        .arg(format!("-o{}", dst.display()))
        .arg("--")
        .arg(archive)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("启动 7z.exe 失败：{e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = if stderr.trim().is_empty() {
            String::from_utf8_lossy(&output.stdout)
        } else {
            stderr
        };
        return Err(format!("解压外部存档失败：{}", msg.trim()).into());
    }
    Ok(())
}

/// 在解压目录中按层序查找与原存档目录同名的子目录（忽略 ASCII 大小写，跳过 `__MACOSX`）；
/// 找到后以最浅层的匹配目录作为快照内容，未找到则回退到解压根目录。
fn find_matching_save_dir(dir: &Path, expected_name: Option<&OsStr>) -> PathBuf {
    let Some(expected) = expected_name else {
        return dir.to_path_buf();
    };
    let mut queue = VecDeque::from([dir.to_path_buf()]);
    while let Some(current) = queue.pop_front() {
        let mut subdirs: Vec<PathBuf> = fs::read_dir(&current)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                entry.file_type().is_ok_and(|t| t.is_dir())
                    && !entry.file_name().eq_ignore_ascii_case("__MACOSX")
            })
            .map(|entry| entry.path())
            .collect();
        subdirs.sort();
        for sub in subdirs {
            if sub
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(expected))
            {
                return sub;
            }
            queue.push_back(sub);
        }
    }
    dir.to_path_buf()
}

/// `fill` 将快照内容写入暂存目录并返回内容根目录，成功后整体提交为 `{saves_root}/{save_id}`。
fn commit_slot(
    saves_root: &Path,
    save_id: &str,
    fill: impl FnOnce(&Path) -> CoreResult<PathBuf>,
) -> CoreResult<(PathBuf, i64)> {
    if !crate::util::is_safe_filename(save_id) {
        return Err("无效的存档位标识。".into());
    }
    let target = saves_root.join(save_id);
    let staging = saves_root.join(format!(".tmp-{save_id}"));
    fs::create_dir_all(&staging)
        .map_err(|e| format!("创建存档暂存目录失败（{}）：{e}", staging.display()))?;
    let committed = fill(&staging).and_then(|content| {
        fs::rename(&content, &target)
            .map_err(|e| format!("提交存档快照目录失败（{}）：{e}", target.display()).into())
    });
    let _ = fs::remove_dir_all(&staging);
    committed?;
    let size_bytes = i64::try_from(dir_size_bytes(&target)).unwrap_or(i64::MAX);
    Ok((clean_absolute_path(&target), size_bytes))
}

/// 备份：将 `orig_save_dir` 完整拷贝到 `{saves_root}/{save_id}`。
pub fn backup_save_dir(
    orig_save_dir: &Path,
    saves_root: &Path,
    save_id: &str,
) -> CoreResult<(PathBuf, i64)> {
    if !orig_save_dir.is_dir() {
        return Err(format!("游戏存档目录不存在或不是目录：{}", orig_save_dir.display()).into());
    }
    ensure_separate(orig_save_dir, saves_root)?;
    commit_slot(saves_root, save_id, |staging| {
        copy_dir_contents(orig_save_dir, staging)?;
        Ok(staging.to_path_buf())
    })
}

/// 导入外部存档（目录 / 压缩包 / 单个存档文件）至 `{saves_root}/{save_id}`。
pub fn import_save_to_slot(
    source: &Path,
    orig_save_dir: &Path,
    saves_root: &Path,
    save_id: &str,
    resource_dir: Option<&Path>,
) -> CoreResult<(PathBuf, i64)> {
    commit_slot(saves_root, save_id, |staging| {
        if source.is_dir() {
            copy_dir_contents(source, staging)?;
            return Ok(staging.to_path_buf());
        }
        if is_archive_file(source) {
            let seven_zip = resolve_resource_file(resource_dir, &["7z"], "7z.exe")
                .ok_or("未找到内置 7z.exe，无法解压存档压缩包。")?;
            extract_archive_with_7z(&seven_zip, source, staging)?;
            return Ok(find_matching_save_dir(staging, orig_save_dir.file_name()));
        }
        let file_name = source.file_name().ok_or("无法解析导入文件名。")?;
        fs::create_dir_all(staging)
            .map_err(|e| format!("创建导入暂存目录失败（{}）：{e}", staging.display()))?;
        fs::copy(source, staging.join(file_name))
            .map_err(|e| format!("复制外部存档文件失败（{}）：{e}", source.display()))?;
        Ok(staging.to_path_buf())
    })
}

/// 还原：将游戏原存档目录 `orig_save_dir` 链接到目标快照目录 `slot_dir`。
pub fn restore_slot_via_link(slot_dir: &Path, orig_save_dir: &Path) -> CoreResult<()> {
    if !slot_dir.is_dir() {
        return Err(format!("存档快照目录不存在，无法还原：{}", slot_dir.display()).into());
    }
    ensure_separate(orig_save_dir, slot_dir)?;

    if let Some(prev) = read_dir_link_target(orig_save_dir) {
        if paths_equal(&prev, slot_dir) {
            return Ok(());
        }
        remove_dir_link(orig_save_dir)?;
        return create_dir_link(orig_save_dir, slot_dir).inspect_err(|_| {
            let _ = create_dir_link(orig_save_dir, &prev);
        });
    }

    match fs::symlink_metadata(orig_save_dir) {
        Err(_) => create_dir_link(orig_save_dir, slot_dir),
        Ok(meta) if !meta.is_dir() => Err(format!(
            "指定的存档路径是文件而非目录，无法还原链接：{}",
            orig_save_dir.display()
        )
        .into()),
        Ok(_) => {
            let staged_old =
                orig_save_dir.with_file_name(format!(".vnbox-save-swap-{}", generate_id("swap")));
            fs::rename(orig_save_dir, &staged_old).map_err(|e| {
                format!("无法替换原存档目录（可能正被游戏占用，请先关闭游戏后重试）：{e}")
            })?;
            if let Err(err) = create_dir_link(orig_save_dir, slot_dir) {
                let _ = fs::rename(&staged_old, orig_save_dir);
                return Err(err);
            }
            let _ = fs::remove_dir_all(&staged_old);
            Ok(())
        }
    }
}

/// 判断 `orig_save_dir` 当前是否正通过目录链接指向 `slot_dir`。
pub fn is_slot_linked_at_save_dir(orig_save_dir: &Path, slot_dir: &Path) -> bool {
    read_dir_link_target(orig_save_dir).is_some_and(|target| paths_equal(&target, slot_dir))
}

/// 删除存档位对应的磁盘快照目录；若 `orig_save_dir` 正链接到该目录，则先将原目录实体化还原为普通目录，避免悬空链接或数据丢失。
pub fn delete_slot_files(
    slot_dir: &Path,
    save_id: &str,
    orig_save_dir: Option<&Path>,
) -> CoreResult<()> {
    // 安全守卫：快照目录名必须是存档位 ID，避免数据库中的异常路径误删外部目录。
    if slot_dir.file_name() != Some(OsStr::new(save_id)) {
        return Ok(());
    }
    if let Some(orig) = orig_save_dir
        && is_slot_linked_at_save_dir(orig, slot_dir)
    {
        materialize_linked_save_dir(orig, slot_dir)?;
    }
    match fs::remove_dir_all(slot_dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(format!("删除存档快照目录失败（{}）：{e}", slot_dir.display()).into())
        }
        _ => Ok(()),
    }
}

/// 若外部存档目录 `orig_save_dir` 正通过目录链接指向 `root`（如 `{install_dir}/_vnbox/saves`）下的快照，
/// 则在删除 `root` 前先将其还原为独立普通目录（目标不存在时仅移除悬空链接），避免删盘后存档丢失。
pub fn detach_save_dir_link_under(orig_save_dir: &Path, root: &Path) -> CoreResult<()> {
    if paths_overlap(orig_save_dir, root) {
        return Ok(());
    }
    let Some(target) = read_dir_link_target(orig_save_dir) else {
        return Ok(());
    };
    if path_key(&target).starts_with(path_key(root)) {
        materialize_linked_save_dir(orig_save_dir, &target)?;
    }
    Ok(())
}

/// 将当前指向 `slot_dir` 的链接 `orig_save_dir` 实体化为独立的普通目录。
fn materialize_linked_save_dir(orig_save_dir: &Path, slot_dir: &Path) -> CoreResult<()> {
    if !slot_dir.is_dir() {
        return remove_dir_link(orig_save_dir);
    }
    let staged = orig_save_dir.with_file_name(format!(".vnbox-save-mat-{}", generate_id("mat")));
    let result = copy_dir_contents(slot_dir, &staged)
        .and_then(|()| remove_dir_link(orig_save_dir))
        .and_then(|()| {
            fs::rename(&staged, orig_save_dir).map_err(|e| {
                let _ = create_dir_link(orig_save_dir, slot_dir);
                format!("恢复实体存档目录失败（{}）：{e}", orig_save_dir.display()).into()
            })
        });
    if result.is_err() {
        let _ = fs::remove_dir_all(&staged);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(prefix: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("{prefix}-{}", generate_id("test")));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// 模拟游戏安装目录，返回 `(install_dir, saves_root)`。
        fn game(&self) -> (PathBuf, PathBuf) {
            let install = self.0.join("Game");
            let root = saves_root(&install.to_string_lossy()).unwrap();
            (install, root)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn saves_root_lives_under_install_dir() {
        assert_eq!(
            saves_root(r" D:\Games\VN ").unwrap(),
            Path::new(r"D:\Games\VN").join("_vnbox").join("saves")
        );
        assert!(saves_root("  ").is_err());
    }

    #[test]
    fn backup_restore_switch_and_delete_preserve_saves_via_links() {
        let root = TempRoot::new("vnbox-save-backup");
        let (install, saves_root) = root.game();
        let orig_save = install.join("savedata");
        fs::create_dir_all(orig_save.join("sub")).unwrap();
        fs::write(orig_save.join("slot1.sav"), b"route-a").unwrap();
        fs::write(orig_save.join("sub").join("sys.dat"), b"cfg-a").unwrap();

        let (slot_a, size_a) = backup_save_dir(&orig_save, &saves_root, "save-a").unwrap();
        assert_eq!(slot_a, install.join("_vnbox").join("saves").join("save-a"));
        assert_eq!(size_a, 12);
        assert_eq!(fs::read(slot_a.join("slot1.sav")).unwrap(), b"route-a");

        // 原存档变化后创建第二个备份 save-b
        fs::write(orig_save.join("slot1.sav"), b"route-b-progress").unwrap();
        let (slot_b, size_b) = backup_save_dir(&orig_save, &saves_root, "save-b").unwrap();
        assert_eq!(size_b, 21);
        assert_eq!(
            fs::read(slot_b.join("slot1.sav")).unwrap(),
            b"route-b-progress"
        );
        // save-a 仍保持快照独立
        assert_eq!(fs::read(slot_a.join("slot1.sav")).unwrap(), b"route-a");

        // 还原 save-a：原目录变为指向 save-a 的目录联接
        restore_slot_via_link(&slot_a, &orig_save).unwrap();
        assert!(is_dir_link(&orig_save));
        assert!(is_slot_linked_at_save_dir(&orig_save, &slot_a));
        assert_eq!(fs::read(orig_save.join("slot1.sav")).unwrap(), b"route-a");

        // 已链接的快照目录作为备份源时，链接目录内容会被正常拷贝
        let (slot_c, size_c) = backup_save_dir(&orig_save, &saves_root, "save-c").unwrap();
        assert_eq!(size_c, 12);
        assert_eq!(fs::read(slot_c.join("slot1.sav")).unwrap(), b"route-a");

        // 切换到 save-b：原目录联接切至 save-b，save-a 数据完好保留
        restore_slot_via_link(&slot_b, &orig_save).unwrap();
        assert!(is_slot_linked_at_save_dir(&orig_save, &slot_b));
        assert_eq!(
            fs::read(orig_save.join("slot1.sav")).unwrap(),
            b"route-b-progress"
        );
        assert_eq!(fs::read(slot_a.join("slot1.sav")).unwrap(), b"route-a");

        // 删除非激活槽位 save-a：不影响当前 orig_save (save-b)
        delete_slot_files(&slot_a, "save-a", Some(&orig_save)).unwrap();
        assert!(!slot_a.exists());
        assert_eq!(
            fs::read(orig_save.join("slot1.sav")).unwrap(),
            b"route-b-progress"
        );

        // 删除当前激活槽位 save-b：先将 orig_save 实体化为普通目录，数据不丢失且不留悬空链接
        delete_slot_files(&slot_b, "save-b", Some(&orig_save)).unwrap();
        assert!(!slot_b.exists());
        assert!(!is_dir_link(&orig_save));
        assert!(orig_save.is_dir());
        assert_eq!(
            fs::read(orig_save.join("slot1.sav")).unwrap(),
            b"route-b-progress"
        );
    }

    #[test]
    fn rejects_install_dir_as_save_dir() {
        let root = TempRoot::new("vnbox-save-overlap");
        let (install, saves_root) = root.game();
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("data.sav"), b"x").unwrap();

        let err = backup_save_dir(&install, &saves_root, "save-1").unwrap_err();
        assert!(err.as_str().contains("重叠"));

        let slot = saves_root.join("save-2");
        fs::create_dir_all(&slot).unwrap();
        let err = restore_slot_via_link(&slot, &install).unwrap_err();
        assert!(err.as_str().contains("重叠"));
        assert!(install.join("data.sav").is_file());
    }

    #[test]
    fn delete_refuses_paths_not_named_after_slot() {
        let root = TempRoot::new("vnbox-save-guard");
        let foreign = root.0.join("UserData");
        fs::create_dir_all(&foreign).unwrap();

        delete_slot_files(&foreign, "save-1", None).unwrap();
        assert!(foreign.is_dir());
    }

    #[test]
    fn import_single_file_and_restore() {
        let root = TempRoot::new("vnbox-save-import");
        let (install, saves_root) = root.game();
        let orig_save = install.join("savedata");
        let external = root.0.join("allcg.sav");
        fs::write(&external, b"all-cg-unlocked").unwrap();

        let (slot_dir, size) =
            import_save_to_slot(&external, &orig_save, &saves_root, "save-imp", None).unwrap();
        assert_eq!(size, 15);
        assert_eq!(
            fs::read(slot_dir.join("allcg.sav")).unwrap(),
            b"all-cg-unlocked"
        );

        // 原目录尚不存在时也可直接还原链接
        restore_slot_via_link(&slot_dir, &orig_save).unwrap();
        assert!(is_slot_linked_at_save_dir(&orig_save, &slot_dir));
        assert_eq!(
            fs::read(orig_save.join("allcg.sav")).unwrap(),
            b"all-cg-unlocked"
        );
    }

    #[test]
    fn import_archive_strips_wrapper_folder() {
        let root = TempRoot::new("vnbox-save-import-zip");
        let (install, saves_root) = root.game();
        let orig_save = install.join("savedata");
        let wrapper = root.0.join("pack").join("SaveData");
        fs::create_dir_all(&wrapper).unwrap();
        fs::write(wrapper.join("a.sav"), b"zip-save").unwrap();

        let seven_zip = resolve_resource_file(None, &["7z"], "7z.exe").unwrap();
        let archive = root.0.join("pack.zip");
        let status = hidden_command(&seven_zip)
            .arg("a")
            .arg(&archive)
            .arg(&wrapper)
            .output()
            .unwrap()
            .status;
        assert!(status.success());

        let (slot_dir, size) =
            import_save_to_slot(&archive, &orig_save, &saves_root, "save-zip", None).unwrap();
        assert_eq!(size, 8);
        assert_eq!(fs::read(slot_dir.join("a.sav")).unwrap(), b"zip-save");
        assert!(!saves_root.join(".tmp-save-zip").exists());
    }

    #[test]
    fn import_archive_finds_nested_matching_save_dir() {
        let root = TempRoot::new("vnbox-save-import-nested");
        let (install, saves_root) = root.game();
        let orig_save = install.join("savedata");

        let pack_root = root.0.join("pack");
        let macosx = pack_root.join("__MACOSX").join("savedata");
        let nested = pack_root.join("全CG存档").join("AppData").join("SaveData");
        fs::create_dir_all(&macosx).unwrap();
        fs::create_dir_all(&nested).unwrap();
        fs::write(pack_root.join("README.txt"), b"readme").unwrap();
        fs::write(macosx.join("._a.sav"), b"apple-double").unwrap();
        fs::write(nested.join("allcg.sav"), b"nested-save").unwrap();

        let seven_zip = resolve_resource_file(None, &["7z"], "7z.exe").unwrap();
        let archive = root.0.join("nested.zip");
        let status = hidden_command(&seven_zip)
            .args(["a"])
            .arg(&archive)
            .arg(pack_root.join("*"))
            .output()
            .unwrap()
            .status;
        assert!(status.success());

        let (slot_dir, size) =
            import_save_to_slot(&archive, &orig_save, &saves_root, "save-nested", None).unwrap();
        assert_eq!(size, 11);
        assert_eq!(
            fs::read(slot_dir.join("allcg.sav")).unwrap(),
            b"nested-save"
        );
        assert!(!slot_dir.join("README.txt").exists());
        assert!(!slot_dir.join("._a.sav").exists());
        assert!(!saves_root.join(".tmp-save-nested").exists());
    }

    #[test]
    fn find_matching_save_dir_prefers_shallowest_and_falls_back() {
        let root = TempRoot::new("vnbox-save-find-dir");

        let shallow_case = root.0.join("shallow");
        fs::create_dir_all(shallow_case.join("SaveData")).unwrap();
        fs::create_dir_all(shallow_case.join("a_dir").join("SaveData")).unwrap();
        assert_eq!(
            find_matching_save_dir(&shallow_case, Some(OsStr::new("savedata"))),
            shallow_case.join("SaveData")
        );

        let fallback_case = root.0.join("fallback");
        fs::create_dir_all(fallback_case.join("other")).unwrap();
        fs::write(fallback_case.join("slot1.sav"), b"raw").unwrap();
        assert_eq!(
            find_matching_save_dir(&fallback_case, Some(OsStr::new("savedata"))),
            fallback_case
        );
    }

    #[test]
    fn import_encrypted_archive_fails_immediately_without_hanging() {
        let root = TempRoot::new("vnbox-save-import-enc");
        let (install, saves_root) = root.game();
        let orig_save = install.join("savedata");
        let payload = root.0.join("secret.sav");
        fs::write(&payload, b"secret").unwrap();

        let seven_zip = resolve_resource_file(None, &["7z"], "7z.exe").unwrap();
        let archive = root.0.join("enc.zip");
        let status = hidden_command(&seven_zip)
            .args(["a", "-psecret123"])
            .arg(&archive)
            .arg(&payload)
            .output()
            .unwrap()
            .status;
        assert!(status.success());

        let err =
            import_save_to_slot(&archive, &orig_save, &saves_root, "save-enc", None).unwrap_err();
        assert!(err.as_str().contains("解压外部存档失败"));
    }
}

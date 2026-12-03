use crate::db::{LibraryData, Store};
use crate::error::CoreResult;
use crate::models::ArchivePassword;
use crate::util::unix_now;

/// 压缩包密码本 (`archive_passwords`) 仓储。
pub struct ArchivePasswordRepo;

impl ArchivePasswordRepo {
    pub(crate) fn insert_if_absent_in(
        lib: &mut LibraryData,
        id: &str,
        password: &str,
        label: &str,
        pinned: bool,
    ) -> Option<ArchivePassword> {
        if lib
            .archive_passwords
            .iter()
            .any(|item| item.password == password)
        {
            return None;
        }
        let item = ArchivePassword {
            id: id.to_string(),
            password: password.to_string(),
            label: label.to_string(),
            pinned,
            last_used_at: None,
            created_at: unix_now(),
        };
        lib.archive_passwords.push(item.clone());
        Some(item)
    }

    /// 新增密码；密码已存在时返回 `None`。
    pub fn insert_if_absent(
        store: &Store,
        id: &str,
        password: &str,
        label: &str,
        pinned: bool,
    ) -> CoreResult<Option<ArchivePassword>> {
        store.mutate_library(|lib| {
            let created = Self::insert_if_absent_in(lib, id, password, label, pinned);
            let changed = created.is_some();
            Ok((created, changed))
        })
    }

    /// 按置顶优先、最近使用优先、创建时间倒序返回全部密码（便于自动解压依次尝试）。
    pub fn list_all(store: &Store) -> CoreResult<Vec<ArchivePassword>> {
        Ok(store.read_library(|lib| {
            let mut items = lib.archive_passwords.clone();
            items.sort_by(|a, b| {
                b.pinned
                    .cmp(&a.pinned)
                    .then_with(|| b.last_used_at.cmp(&a.last_used_at))
                    .then_with(|| b.created_at.cmp(&a.created_at))
                    .then_with(|| b.id.cmp(&a.id))
            });
            items
        }))
    }

    /// 切换置顶状态并返回切换后的值；条目不存在时返回 `None`。
    pub fn toggle_pinned(store: &Store, id: &str) -> CoreResult<Option<bool>> {
        store.mutate_library(|lib| {
            let Some(item) = lib.archive_passwords.iter_mut().find(|p| p.id == id) else {
                return Ok((None, false));
            };
            item.pinned = !item.pinned;
            Ok((Some(item.pinned), true))
        })
    }

    /// 记录该密码刚刚成功使用。
    pub fn mark_used(store: &Store, id: &str) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let Some(item) = lib.archive_passwords.iter_mut().find(|p| p.id == id) else {
                return Ok((false, false));
            };
            item.last_used_at = Some(unix_now());
            Ok((true, true))
        })
    }

    pub fn delete(store: &Store, id: &str) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let before = lib.archive_passwords.len();
            lib.archive_passwords.retain(|p| p.id != id);
            let removed = lib.archive_passwords.len() != before;
            Ok((removed, removed))
        })
    }

    pub fn clear(store: &Store) -> CoreResult<u64> {
        store.mutate_library(|lib| {
            let count = lib.archive_passwords.len() as u64;
            if count == 0 {
                return Ok((0, false));
            }
            lib.archive_passwords.clear();
            Ok((count, true))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory_store;

    #[test]
    fn password_insert_dedupe_order_pin_and_clear() {
        let store = memory_store();

        let pw1 = ArchivePasswordRepo::insert_if_absent(&store, "pw1", "secret123", "常规", false)
            .unwrap()
            .unwrap();
        assert!(
            ArchivePasswordRepo::insert_if_absent(&store, "dup", "secret123", "", false)
                .unwrap()
                .is_none()
        );
        ArchivePasswordRepo::insert_if_absent(&store, "pw2", "other", "", false)
            .unwrap()
            .unwrap();

        assert!(ArchivePasswordRepo::mark_used(&store, &pw1.id).unwrap());
        assert_eq!(ArchivePasswordRepo::list_all(&store).unwrap()[0].id, "pw1");

        assert_eq!(
            ArchivePasswordRepo::toggle_pinned(&store, "pw2").unwrap(),
            Some(true)
        );
        assert_eq!(ArchivePasswordRepo::list_all(&store).unwrap()[0].id, "pw2");
        assert_eq!(
            ArchivePasswordRepo::toggle_pinned(&store, "pw2").unwrap(),
            Some(false)
        );
        assert_eq!(
            ArchivePasswordRepo::toggle_pinned(&store, "missing").unwrap(),
            None
        );

        assert!(ArchivePasswordRepo::delete(&store, "pw1").unwrap());
        assert_eq!(ArchivePasswordRepo::clear(&store).unwrap(), 1);
    }
}

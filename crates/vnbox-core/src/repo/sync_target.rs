use crate::db::Store;
use crate::error::CoreResult;
use crate::models::SyncTarget;
use crate::repo::cmp_ascii_nocase;

/// 同步 / 备份目标 (`sync_targets`) 仓储。
pub struct SyncTargetRepo;

impl SyncTargetRepo {
    pub fn create(store: &Store, target: &SyncTarget) -> CoreResult<SyncTarget> {
        store.mutate_library(|lib| {
            if lib.sync_targets.iter().any(|t| t.id == target.id) {
                return Err(format!("同步目标 ID 已存在：{}", target.id).into());
            }
            lib.sync_targets.push(target.clone());
            Ok((target.clone(), true))
        })
    }

    pub fn find_by_id(store: &Store, id: &str) -> CoreResult<Option<SyncTarget>> {
        Ok(store.read_library(|lib| lib.sync_targets.iter().find(|t| t.id == id).cloned()))
    }

    pub fn list_all(store: &Store) -> CoreResult<Vec<SyncTarget>> {
        Ok(store.read_library(|lib| {
            let mut list = lib.sync_targets.clone();
            list.sort_by(|a, b| cmp_ascii_nocase(&a.name, &b.name).then_with(|| a.id.cmp(&b.id)));
            list
        }))
    }

    pub fn list_enabled(store: &Store) -> CoreResult<Vec<SyncTarget>> {
        Ok(store.read_library(|lib| {
            let mut list: Vec<SyncTarget> = lib
                .sync_targets
                .iter()
                .filter(|t| t.enabled)
                .cloned()
                .collect();
            list.sort_by(|a, b| cmp_ascii_nocase(&a.name, &b.name).then_with(|| a.id.cmp(&b.id)));
            list
        }))
    }

    pub fn update(store: &Store, target: &SyncTarget) -> CoreResult<Option<SyncTarget>> {
        store.mutate_library(|lib| {
            let Some(existing) = lib.sync_targets.iter_mut().find(|t| t.id == target.id) else {
                return Ok((None, false));
            };
            *existing = target.clone();
            Ok((Some(existing.clone()), true))
        })
    }

    pub fn set_enabled(store: &Store, id: &str, enabled: bool) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let Some(existing) = lib.sync_targets.iter_mut().find(|t| t.id == id) else {
                return Ok((false, false));
            };
            existing.enabled = enabled;
            Ok((true, true))
        })
    }

    pub fn delete(store: &Store, id: &str) -> CoreResult<bool> {
        store.mutate_library(|lib| {
            let before = lib.sync_targets.len();
            lib.sync_targets.retain(|t| t.id != id);
            let removed = lib.sync_targets.len() != before;
            Ok((removed, removed))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory_store;
    use crate::models::{SyncProvider, SyncTargetConfig};

    #[test]
    fn sync_target_create_and_toggle() {
        let store = memory_store();
        let target = SyncTargetRepo::create(
            &store,
            &SyncTarget {
                id: "st1".into(),
                name: "坚果云".into(),
                provider: SyncProvider::Webdav,
                endpoint_url: Some("https://dav.jianguoyun.com/dav/".into()),
                username: Some("user@example.com".into()),
                secret: Some("keyring:vnbox:st1".into()),
                remote_base_path: Some("/VNBox".into()),
                enabled: true,
                config: Some(SyncTargetConfig {
                    max_versions: Some(5),
                    ..Default::default()
                }),
            },
        )
        .unwrap();
        assert_eq!(SyncTargetRepo::list_enabled(&store).unwrap().len(), 1);
        assert!(SyncTargetRepo::set_enabled(&store, &target.id, false).unwrap());
        assert!(SyncTargetRepo::list_enabled(&store).unwrap().is_empty());
    }
}

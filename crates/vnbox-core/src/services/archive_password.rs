use serde::{Deserialize, Serialize};

use crate::db::Store;
use crate::error::CoreResult;
use crate::models::ArchivePassword;
use crate::repo::ArchivePasswordRepo;
use crate::util::generate_id;

const DEFAULT_BATCH_LABEL: &str = "批量导入";

#[derive(Debug, Clone, Deserialize)]
pub struct BatchPasswordItem {
    pub password: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchImportPasswordsResult {
    pub added: usize,
    pub skipped: usize,
    pub items: Vec<ArchivePassword>,
}

pub async fn list_archive_passwords(store: &Store) -> CoreResult<Vec<ArchivePassword>> {
    ArchivePasswordRepo::list_all(store)
}

pub async fn create_archive_password(
    store: &Store,
    password: String,
    label: String,
    pinned: Option<bool>,
) -> CoreResult<ArchivePassword> {
    let password = password.trim();
    if password.is_empty() {
        return Err("密码不能为空".into());
    }
    ArchivePasswordRepo::insert_if_absent(
        store,
        &generate_id("pwd"),
        password,
        label.trim(),
        pinned.unwrap_or(false),
    )?
    .ok_or_else(|| "DUPLICATE".into())
}

pub async fn batch_import_archive_passwords(
    store: &Store,
    entries: Vec<BatchPasswordItem>,
) -> CoreResult<BatchImportPasswordsResult> {
    let (added, skipped) = store.mutate_library(|lib| {
        let mut added = 0usize;
        let mut skipped = 0usize;
        for entry in &entries {
            let password = entry.password.trim();
            if password.is_empty() {
                continue;
            }
            let label = Some(entry.label.trim())
                .filter(|l| !l.is_empty())
                .unwrap_or(DEFAULT_BATCH_LABEL);
            match ArchivePasswordRepo::insert_if_absent_in(
                lib,
                &generate_id("pwd"),
                password,
                label,
                false,
            ) {
                Some(_) => added += 1,
                None => skipped += 1,
            }
        }
        Ok(((added, skipped), added > 0))
    })?;

    let items = ArchivePasswordRepo::list_all(store)?;
    Ok(BatchImportPasswordsResult {
        added,
        skipped,
        items,
    })
}

pub async fn toggle_pin_archive_password(store: &Store, id: String) -> CoreResult<bool> {
    ArchivePasswordRepo::toggle_pinned(store, &id)?
        .ok_or_else(|| format!("未找到密码条目: {id}").into())
}

pub async fn delete_archive_password(store: &Store, id: String) -> CoreResult<bool> {
    ArchivePasswordRepo::delete(store, &id)
}

pub async fn clear_archive_passwords(store: &Store) -> CoreResult<u64> {
    ArchivePasswordRepo::clear(store)
}

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::db::Store;
use crate::error::CoreResult;
use crate::models::ArchivePassword;
use crate::repo::ArchivePasswordRepo;
use crate::util::{generate_id, unix_now};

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

/// 尚未落库的本地临时密码条目（乐观更新用，入库后替换为真实记录）。
pub fn draft_archive_password(password: String, label: String) -> ArchivePassword {
    ArchivePassword {
        id: generate_id("pwd"),
        password,
        label,
        pinned: false,
        last_used_at: None,
        created_at: unix_now(),
    }
}

/// 解析批量导入密码文本：支持按换行、分号或制表符拆分，可选 `密码 #备注` 语法。
pub fn parse_batch_password_lines(raw_text: &str) -> Vec<(String, String)> {
    let mut parsed = Vec::new();
    for line in raw_text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some((left, right)) = line.split_once(" #") {
            let password = left.trim();
            if !password.is_empty() {
                parsed.push((password.to_string(), right.trim().to_string()));
            }
            continue;
        }
        parsed.extend(
            line.split([';', '；', '\t'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| (s.to_string(), String::new())),
        );
    }
    parsed
}

/// 由批量文本生成待导入条目（逆序，便于逐条插入列表头部后保持原有顺序），
/// 跳过与 `existing` 或彼此重复的密码，空备注使用默认标签；返回 `(条目, 跳过数)`。
pub fn plan_batch_import<'a>(
    raw_text: &str,
    existing: impl IntoIterator<Item = &'a str>,
) -> (Vec<BatchPasswordItem>, usize) {
    let mut seen: HashSet<String> = existing.into_iter().map(str::to_string).collect();
    let mut skipped = 0usize;
    let mut items = Vec::new();
    for (password, note) in parse_batch_password_lines(raw_text).into_iter().rev() {
        if !seen.insert(password.clone()) {
            skipped += 1;
            continue;
        }
        let label = if note.is_empty() {
            DEFAULT_BATCH_LABEL.to_string()
        } else {
            note
        };
        items.push(BatchPasswordItem { password, label });
    }
    (items, skipped)
}

/// 置顶优先、新建在前，再按关键字（忽略大小写）过滤密码与备注。
pub fn filter_passwords<'a>(all: &'a [ArchivePassword], query: &str) -> Vec<&'a ArchivePassword> {
    let q = query.trim().to_lowercase();
    let mut list: Vec<&ArchivePassword> = all
        .iter()
        .filter(|item| {
            q.is_empty()
                || item.password.to_lowercase().contains(&q)
                || item.label.to_lowercase().contains(&q)
        })
        .collect();
    list.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.created_at.cmp(&a.created_at))
    });
    list
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[test]
    fn parses_notes_and_separators() {
        let parsed = parse_batch_password_lines("终点 #终点论坛\n a;b；c\td \n\n");
        let pairs: Vec<(&str, &str)> = parsed
            .iter()
            .map(|(p, n)| (p.as_str(), n.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("终点", "终点论坛"),
                ("a", ""),
                ("b", ""),
                ("c", ""),
                ("d", "")
            ]
        );
    }

    #[test]
    fn batch_plan_skips_duplicates_and_defaults_label() {
        let (items, skipped) = plan_batch_import("a\nb #note\na", ["b"]);
        assert_eq!(skipped, 2);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].password, "a");
        assert_eq!(items[0].label, DEFAULT_BATCH_LABEL);
    }
}

use std::collections::{HashMap, HashSet};

use gpui::{Context, Task};
use vnbox_core::models::ArchivePassword;
use vnbox_core::services::archive_password::{self, draft_archive_password, plan_batch_import};

use super::SettingsState;
use crate::services::AppServices;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddPasswordOutcome {
    Empty,
    Duplicate,
    Added,
}

impl SettingsState {
    /// 将刚入库的密码记录与内存中的临时条目对账：
    /// 临时条目仍在则替换为真实记录并补同步期间的置顶变更；已被用户单条删除则补发 DB 删除。
    fn reconcile_temp_password(
        &mut self,
        temp_id: &str,
        saved: Option<ArchivePassword>,
        cx: &mut Context<Self>,
    ) {
        self.pending_temp_passwords.remove(temp_id);
        match (self.passwords.iter_mut().find(|p| p.id == temp_id), saved) {
            (Some(entry), Some(saved)) => {
                let desired_pinned = entry.pinned;
                let saved_id = saved.id.clone();
                let saved_pinned = saved.pinned;
                *entry = saved;
                if desired_pinned != saved_pinned {
                    entry.pinned = desired_pinned;
                    let store = AppServices::store(cx);
                    self.writer.push("置顶密码", async move {
                        archive_password::toggle_pin_archive_password(&store, saved_id).await
                    });
                }
            }
            (Some(_), None) => {
                self.passwords.retain(|p| p.id != temp_id);
            }
            (None, Some(saved)) => {
                let id = saved.id;
                let store = AppServices::store(cx);
                self.writer.push("删除密码", async move {
                    archive_password::delete_archive_password(&store, id).await
                });
            }
            (None, None) => {}
        }
    }

    pub fn add_password(
        &mut self,
        raw_password: &str,
        raw_note: &str,
        cx: &mut Context<Self>,
    ) -> AddPasswordOutcome {
        let password = raw_password.trim().to_string();
        let label = raw_note.trim().to_string();
        if password.is_empty() {
            return AddPasswordOutcome::Empty;
        }
        if self.passwords.iter().any(|p| p.password == password) {
            return AddPasswordOutcome::Duplicate;
        }

        let epoch = self.passwords_epoch;
        let entry = draft_archive_password(password.clone(), label.clone());
        let temp_id = entry.id.clone();
        self.pending_temp_passwords.insert(temp_id.clone());
        self.passwords.insert(0, entry);
        self.changed(cx);

        let store = AppServices::store(cx);
        let req = self.writer.run(async move {
            archive_password::create_archive_password(&store, password, label, Some(false)).await
        });
        cx.spawn(async move |this, cx| {
            let res = req.await;
            let _ = this.update(cx, |state, cx| {
                if state.passwords_epoch != epoch {
                    return;
                }
                match res {
                    Ok(saved) => {
                        state.reconcile_temp_password(&temp_id, Some(saved), cx);
                        cx.notify();
                    }
                    Err(err) => {
                        eprintln!("添加密码失败：{err}");
                        state.pending_temp_passwords.remove(&temp_id);
                        state.passwords.retain(|p| p.id != temp_id);
                        cx.notify();
                    }
                }
            });
        })
        .detach();

        AddPasswordOutcome::Added
    }

    /// 批量导入，返回 `(新增数, 跳过的重复数)`。
    pub fn batch_import_passwords(
        &mut self,
        raw_text: &str,
        cx: &mut Context<Self>,
    ) -> Task<(usize, usize)> {
        let (entries, skipped) =
            plan_batch_import(raw_text, self.passwords.iter().map(|p| p.password.as_str()));
        let mut temp_entries = Vec::with_capacity(entries.len());
        for item in &entries {
            let entry = draft_archive_password(item.password.clone(), item.label.clone());
            temp_entries.push((entry.id.clone(), item.password.clone()));
            self.pending_temp_passwords.insert(entry.id.clone());
            self.passwords.insert(0, entry);
        }
        if entries.is_empty() {
            return Task::ready((0, skipped));
        }
        let epoch = self.passwords_epoch;
        self.changed(cx);

        let store = AppServices::store(cx);
        let req = self.writer.run(async move {
            archive_password::batch_import_archive_passwords(&store, entries).await
        });
        cx.spawn(async move |this, cx| match req.await {
            Ok(res) => {
                let _ = this.update(cx, |state, cx| {
                    if state.passwords_epoch != epoch {
                        return;
                    }
                    let mut by_password: HashMap<String, ArchivePassword> = res
                        .items
                        .into_iter()
                        .map(|item| (item.password.clone(), item))
                        .collect();
                    for (temp_id, password) in &temp_entries {
                        let saved = by_password.remove(password);
                        state.reconcile_temp_password(temp_id, saved, cx);
                    }
                    cx.notify();
                });
                (res.added, res.skipped)
            }
            Err(err) => {
                eprintln!("批量导入密码失败：{err}");
                let _ = this.update(cx, |state, cx| {
                    if state.passwords_epoch != epoch {
                        return;
                    }
                    let temp_set: HashSet<&str> =
                        temp_entries.iter().map(|(id, _)| id.as_str()).collect();
                    for (id, _) in &temp_entries {
                        state.pending_temp_passwords.remove(id);
                    }
                    state
                        .passwords
                        .retain(|p| !temp_set.contains(p.id.as_str()));
                    cx.notify();
                });
                (0, skipped)
            }
        })
    }

    pub fn remove_password(&mut self, id: String, cx: &mut Context<Self>) {
        let before = self.passwords.len();
        self.passwords.retain(|p| p.id != id);
        if self.passwords.len() == before {
            return;
        }
        if self.pending_temp_passwords.contains(&id) {
            self.changed(cx);
            return;
        }
        self.commit(cx, "删除密码", |store| async move {
            archive_password::delete_archive_password(&store, id).await
        });
    }

    pub fn toggle_pin_password(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(entry) = self.passwords.iter_mut().find(|p| p.id == id) else {
            return;
        };
        entry.pinned = !entry.pinned;
        if self.pending_temp_passwords.contains(&id) {
            self.changed(cx);
            return;
        }
        self.commit(cx, "置顶密码", |store| async move {
            archive_password::toggle_pin_archive_password(&store, id).await
        });
    }

    pub fn clear_passwords(&mut self, cx: &mut Context<Self>) {
        self.passwords_epoch = self.passwords_epoch.wrapping_add(1);
        self.pending_temp_passwords.clear();
        self.passwords.clear();
        self.commit(cx, "清空密码本", |store| async move {
            archive_password::clear_archive_passwords(&store).await
        });
    }
}

//! 删除游戏确认弹窗。

use gpui::{AnyElement, Context, IntoElement as _, SharedString, prelude::*};

use super::LibraryView;
use crate::ui::alert::{AlertDialog, note_block};
use crate::ui::motion::TAP_SCALE_PILL;
use crate::ui::surfaces::{DialogTone, dialog_button};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;

impl LibraryView {
    pub(super) fn render_delete_dialog(
        &self,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let pending = self.pending_delete.value()?;
        let (from_disk, deleting, game) = (pending.from_disk, pending.deleting, &pending.game);

        let title = if from_disk {
            format!("删除「{}」及本地文件？", game.title)
        } else {
            format!("从库中移除「{}」？", game.title)
        };
        let description = if from_disk {
            "将从游戏库移除该游戏，并永久删除其所在的本地文件夹，此操作无法撤销。"
        } else {
            "仅从游戏库移除，不会删除电脑上的游戏文件。"
        };
        let confirm_label = match (deleting, from_disk) {
            (true, true) => "删除中...",
            (true, false) => "移除中...",
            (false, true) => "永久删除",
            (false, false) => "移除",
        };
        let confirm_tone = if from_disk {
            DialogTone::Danger
        } else {
            DialogTone::Primary
        };

        let mut extra = Vec::new();
        if from_disk && !game.install_dir.is_empty() {
            extra.push(
                note_block(p)
                    .bg(p.code_surface)
                    .font_family("Consolas")
                    .text_size(gpui::px(11.5))
                    .line_height(gpui::relative(1.6))
                    .child(SharedString::from(game.install_dir.clone()))
                    .into_any_element(),
            );
        }
        if let Some(err) = pending.error.clone() {
            extra.push(
                note_block(p)
                    .bg(p.apple_red.opacity(0.12))
                    .text_color(p.apple_red)
                    .child(err)
                    .into_any_element(),
            );
        }

        let buttons = vec![
            dialog_button("delete-cancel", "取消", DialogTone::Secondary, deleting, p)
                .when(!deleting, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| this.cancel_delete(cx)))
                })
                .tap_scale(TAP_SCALE_PILL)
                .disabled(deleting)
                .into_any_element(),
            dialog_button("delete-confirm", confirm_label, confirm_tone, deleting, p)
                .when(!deleting, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| this.confirm_delete(cx)))
                })
                .tap_scale(TAP_SCALE_PILL)
                .disabled(deleting)
                .into_any_element(),
        ];

        Some(
            AlertDialog {
                id: "delete-dialog",
                open: self.pending_delete.is_open(),
                priority: 2,
                title: title.into(),
                description: description.into(),
                extra,
                buttons,
            }
            .render(p, cx.listener(|this, _, _, cx| this.cancel_delete(cx))),
        )
    }
}

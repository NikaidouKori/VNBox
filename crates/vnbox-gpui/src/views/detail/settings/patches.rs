//! 「补丁管理」页：导入补丁文件夹 / 压缩包（启发式识别真正的补丁根目录，不确定时弹窗交由用户选择），
//! 并以可拖拽排序的层级栈管理覆写优先级；每次调整都会按层级重新把补丁文件链接到游戏目录。

use std::collections::VecDeque;
use std::path::PathBuf;

use crate::ui::icon::Icon;
use gpui::{
    AnyElement, ClickEvent, Context, Div, ElementId, Entity, ExternalPaths, FontWeight,
    IntoElement, Render, SharedString, Stateful, Subscription, Task, Window, div, prelude::*, px,
    relative,
};
use gpui_kit::assets::IconName;
use vnbox_core::models::{Patch, PatchSourceType};
use vnbox_core::patcher::{OverlayReport, PatchRootCandidate};
use vnbox_core::services::patch::{self as patch_service, ImportedGamePatch, PatchImportDraft};

use crate::gpui_tokio::Tokio;
use crate::state::game_config::{GameConfigState, NewPatch};
use crate::ui::alert::AlertDialog;
use crate::ui::motion::{Presence, SPRING_SECTION, TAP_SCALE_PILL};
use crate::ui::settings::{
    Feedback, InlineIconTone, InlineNoteEditor, LiquidToggle, NoteEditState, SettingsGroup,
    inline_icon_button,
};
use crate::ui::surfaces::{DialogTone, dialog_button, empty_state_compact, frosted_elevated};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::Palette;
use crate::utils::{file_name_of, format_bytes, pick_files, pick_folder, strip_archive_extension};

/// 拖拽排序的负载：被拖动补丁在层级栈中的位置。
#[derive(Clone)]
struct PatchDrag {
    from: usize,
    name: SharedString,
}

struct PatchDragPreview {
    name: SharedString,
}

impl Render for PatchDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        frosted_elevated(
            div()
                .rounded_full()
                .px_4()
                .py_2()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.ink),
            &p,
        )
        .child(self.name.clone())
    }
}

/// 等待用户确认补丁根目录的导入草稿。
struct RootChoice {
    draft: PatchImportDraft,
    selected: usize,
    committing: bool,
}

fn new_patch(path: PathBuf) -> NewPatch {
    let file_name = file_name_of(&path);
    let (name, note, source_type) = if path.is_dir() {
        (file_name, "文件夹补丁".to_string(), PatchSourceType::Folder)
    } else {
        let note = format!("来自压缩包（{file_name}）");
        (
            strip_archive_extension(&file_name),
            note,
            PatchSourceType::Archive,
        )
    };
    NewPatch {
        name,
        note,
        source_type,
        source_path: path,
    }
}

fn root_label(candidate: &PatchRootCandidate) -> String {
    if candidate.root_rel.is_empty() {
        "（补丁顶层文件夹）".to_string()
    } else {
        candidate.root_rel.clone()
    }
}

fn mount_label(candidate: &PatchRootCandidate) -> String {
    if candidate.mount.is_empty() {
        "游戏主文件夹".to_string()
    } else {
        format!("游戏文件夹/{}", candidate.mount)
    }
}

/// 单个补丁导入结果的说明文本，以及是否已成功应用到游戏目录。
fn imported_summary(imported: &ImportedGamePatch) -> (String, bool) {
    let c = &imported.candidate;
    let mut text = format!("已导入「{}」并启用", imported.patch.name);
    if !c.root_rel.is_empty() {
        text.push_str(&format!("，来源「{}」", c.root_rel));
    }
    if !c.mount.is_empty() {
        text.push_str(&format!("，应用至「{}」", mount_label(c)));
    }
    text.push_str(&format!(
        "（替换 {} 个、新增 {} 个文件）。",
        c.overwrite_count, c.added_count
    ));
    match &imported.overlay {
        Ok(_) => (text, true),
        Err(err) => (format!("{text}但应用失败：{err}"), false),
    }
}

fn import_feedback(imported: &[ImportedGamePatch], errors: &[String], pending: usize) -> Feedback {
    let mut parts = Vec::new();
    let mut applied = true;
    match imported {
        [] => {}
        [one] => {
            let (text, ok) = imported_summary(one);
            applied = ok;
            parts.push(text);
        }
        many => {
            parts.push(format!("已导入 {} 个补丁并启用。", many.len()));
            if let Some(err) = many.iter().find_map(|i| i.overlay.as_ref().err()) {
                applied = false;
                parts.push(format!("应用补丁失败：{err}"));
            }
        }
    }
    if !errors.is_empty() {
        parts.push(format!("导入失败：{}", errors.join("；")));
    }
    if pending > 0 {
        parts.push(format!("有 {pending} 个补丁需要确认文件位置。"));
    }
    let text = parts.join(" ");
    match (imported.is_empty(), errors.is_empty()) {
        (true, false) => Feedback::error(text),
        (true, true) => Feedback::info(text),
        (false, true) if applied => Feedback::success(text),
        (false, _) => Feedback::warning(text),
    }
}

fn overlay_feedback(result: Result<OverlayReport, String>) -> Feedback {
    match result {
        Ok(report) if report.active_files == 0 => Feedback::success("已还原游戏原始文件。"),
        Ok(report) => Feedback::success(format!(
            "已应用补丁，当前生效 {} 个文件。",
            report.active_files
        )),
        Err(err) => Feedback::error(format!("应用补丁失败：{err}")),
    }
}

pub struct PatchesSection {
    config: Entity<GameConfigState>,
    notes: NoteEditState,
    feedback: Option<Feedback>,
    stack_feedback: Option<Feedback>,
    overlay_gen: u64,
    importing: bool,
    modal_open: bool,
    root_choice: Presence<RootChoice>,
    root_queue: VecDeque<PatchImportDraft>,
    _subscription: Subscription,
}

impl PatchesSection {
    pub fn new(
        config: Entity<GameConfigState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let notes = NoteEditState::new(
            "添加补丁备注...",
            |this: &mut Self| &mut this.notes,
            |this, patch_id, note, cx| {
                this.config
                    .update(cx, |c, cx| c.update_patch_note(&patch_id, note, cx));
            },
            window,
            cx,
        );
        Self {
            notes,
            feedback: None,
            stack_feedback: None,
            overlay_gen: 0,
            importing: false,
            modal_open: false,
            root_choice: Presence::closed(),
            root_queue: VecDeque::new(),
            _subscription: cx.observe(&config, |_, _, cx| cx.notify()),
            config,
        }
    }

    pub fn set_modal_open(&mut self, open: bool) {
        self.modal_open = open;
    }

    /// 取消当前待确认的补丁根目录选择或正在编辑的备注，返回是否有内容被取消。
    pub fn cancel_note_edit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.root_choice.is_open() {
            self.cancel_root_choice(cx);
            return true;
        }
        self.notes.cancel(cx)
    }

    /// 设置框关闭时放弃全部待确认的导入草稿并清理暂存目录。
    pub fn discard_pending_imports(&mut self, cx: &mut Context<Self>) {
        let mut drafts: Vec<PatchImportDraft> = self.root_queue.drain(..).collect();
        if let Some(choice) = self.root_choice.open_value()
            && !choice.committing
        {
            drafts.push(choice.draft.clone());
            self.root_choice
                .exit_with(SPRING_SECTION, cx, |s| &mut s.root_choice);
        }
        for draft in drafts {
            self.config
                .update(cx, |c, cx| c.discard_patch_import(draft, cx));
        }
    }

    fn set_feedback(&mut self, feedback: Feedback, cx: &mut Context<Self>) {
        self.feedback = Some(feedback);
        cx.notify();
    }

    fn import_folder(&mut self, cx: &mut Context<Self>) {
        let picked = pick_folder(cx, "选择补丁文件夹");
        cx.spawn(async move |this, cx| {
            if let Some(path) = picked.await {
                let _ = this.update(cx, |this, cx| this.import_paths(vec![path], cx));
            }
        })
        .detach();
    }

    fn import_archives(&mut self, cx: &mut Context<Self>) {
        let picked = pick_files(cx, "选择补丁压缩包");
        cx.spawn(async move |this, cx| {
            let paths = picked.await;
            if !paths.is_empty() {
                let _ = this.update(cx, |this, cx| this.import_paths(paths, cx));
            }
        })
        .detach();
    }

    /// 导入文件夹 / 压缩包补丁：逐个解析并识别补丁根目录，可确定的直接置顶生效，不确定的排队弹窗确认。
    fn import_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.importing || paths.is_empty() {
            return;
        }
        self.importing = true;
        self.set_feedback(
            Feedback::info(match paths.len() {
                1 => "正在读取补丁…".to_string(),
                n => format!("正在读取 {n} 个补丁…"),
            }),
            cx,
        );
        let config = self.config.clone();
        cx.spawn(async move |this, cx| {
            let (mut imported, mut errors, mut pending) = (Vec::new(), Vec::new(), Vec::new());
            for path in paths {
                let item = new_patch(path);
                let label = item.name.clone();
                let prepared = config
                    .update(cx, |c, cx| c.prepare_patch_import(item, cx))
                    .await;
                let result = match prepared {
                    Ok(draft) if draft.detection.ambiguous => {
                        pending.push(draft);
                        continue;
                    }
                    Ok(draft) => {
                        config
                            .update(cx, |c, cx| c.commit_patch_import(draft, 0, cx))
                            .await
                    }
                    Err(err) => Err(err),
                };
                match result {
                    Ok(item) => imported.push(item),
                    Err(err) => errors.push(format!("「{label}」{err}")),
                }
            }
            let applied = this.update(cx, |this, cx| {
                this.importing = false;
                if !this.modal_open {
                    this.feedback = Some(import_feedback(&imported, &errors, 0));
                    for draft in std::mem::take(&mut pending) {
                        this.config
                            .update(cx, |c, cx| c.discard_patch_import(draft, cx));
                    }
                    cx.notify();
                    return;
                }
                this.feedback = Some(import_feedback(&imported, &errors, pending.len()));
                this.root_queue.extend(std::mem::take(&mut pending));
                this.show_next_root_choice(cx);
                cx.notify();
            });
            if applied.is_err() && !pending.is_empty() {
                cx.update(|cx| {
                    for draft in pending {
                        Tokio::spawn(cx, patch_service::discard_game_patch_import(draft)).detach();
                    }
                });
            }
        })
        .detach();
    }

    fn show_next_root_choice(&mut self, cx: &mut Context<Self>) {
        if self.root_choice.is_open() {
            return;
        }
        if let Some(draft) = self.root_queue.pop_front() {
            self.root_choice.enter(RootChoice {
                draft,
                selected: 0,
                committing: false,
            });
            cx.notify();
        }
    }

    fn close_root_choice(&mut self, cx: &mut Context<Self>) {
        self.root_choice
            .exit_with(SPRING_SECTION, cx, |s| &mut s.root_choice);
        self.show_next_root_choice(cx);
        cx.notify();
    }

    fn select_root(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(choice) = self.root_choice.value_mut()
            && !choice.committing
        {
            choice.selected = ix;
            cx.notify();
        }
    }

    fn cancel_root_choice(&mut self, cx: &mut Context<Self>) {
        let Some(choice) = self.root_choice.open_value() else {
            return;
        };
        if choice.committing {
            return;
        }
        let draft = choice.draft.clone();
        self.feedback = Some(Feedback::info(format!(
            "已取消导入「{}」。",
            draft.input.name
        )));
        self.config
            .update(cx, |c, cx| c.discard_patch_import(draft, cx));
        self.close_root_choice(cx);
    }

    fn confirm_root_choice(&mut self, cx: &mut Context<Self>) {
        if !self.root_choice.is_open() {
            return;
        }
        let Some(choice) = self.root_choice.value_mut() else {
            return;
        };
        if choice.committing {
            return;
        }
        choice.committing = true;
        let (draft, selected) = (choice.draft.clone(), choice.selected);
        let task = self
            .config
            .update(cx, |c, cx| c.commit_patch_import(draft, selected, cx));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let feedback = match task.await {
                Ok(imported) => import_feedback(std::slice::from_ref(&imported), &[], 0),
                Err(err) => Feedback::error(format!("导入补丁失败：{err}")),
            };
            let _ = this.update(cx, |this, cx| {
                this.feedback = Some(feedback);
                if let Some(choice) = this.root_choice.value_mut() {
                    choice.committing = false;
                }
                this.close_root_choice(cx);
            });
        })
        .detach();
    }

    /// 等待补丁层级重新应用完成，并在层级栈下方展示结果（仅最新序号写入反馈，避免乱序覆写）。
    fn track_overlay(&mut self, task: Task<Result<OverlayReport, String>>, cx: &mut Context<Self>) {
        self.overlay_gen = self.overlay_gen.wrapping_add(1);
        let generation = self.overlay_gen;
        cx.spawn(async move |this, cx| {
            let feedback = overlay_feedback(task.await);
            let _ = this.update(cx, |this, cx| {
                if this.overlay_gen == generation {
                    this.stack_feedback = Some(feedback);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn import_button(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        p: &Palette,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let hover = p.recessed;
        let disabled = self.importing;
        div()
            .id(id)
            .flex()
            .flex_1()
            .min_h(px(54.))
            .items_center()
            .justify_center()
            .gap_2()
            .px_4()
            .py_3()
            .text_size(px(14.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.apple_blue)
            .map(|el| {
                if disabled {
                    el.opacity(0.5).cursor_not_allowed()
                } else {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
                }
            })
            .child(Icon::new(icon).size(px(18.)))
            .child(label)
    }

    fn patch_row(
        &self,
        ix: usize,
        patch: &Patch,
        last: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let group = SharedString::from(format!("patch-row-{}", patch.id));
        let drag = PatchDrag {
            from: ix,
            name: patch.name.clone().into(),
        };
        let (begin_id, begin_note) = (patch.id.clone(), patch.note.clone());
        let (toggle_id, remove_id) = (patch.id.clone(), patch.id.clone());
        let ink = p.ink;
        let accent = p.accent_subtle;

        let handle = div()
            .id(ElementId::Name(format!("patch-handle-{}", patch.id).into()))
            .flex()
            .flex_shrink_0()
            .w(px(24.))
            .h(px(28.))
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .cursor_grab()
            .text_color(p.ink_tertiary)
            .hover(move |s| s.text_color(ink))
            .on_drag(drag, |drag, _, _, cx| {
                cx.new(|_| PatchDragPreview {
                    name: drag.name.clone(),
                })
            })
            .child(Icon::new(IconName::GripVertical).size(px(16.)));

        let editing = self.notes.input_for(&patch.id);
        let note = InlineNoteEditor::new(
            ElementId::Name(format!("patch-note-{}", patch.id).into()),
            group.clone(),
            patch.note.clone(),
            editing,
            cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.notes.begin(begin_id.clone(), &begin_note, window, cx);
            }),
        );

        let size_label = format_bytes(patch.size_bytes);
        let info = div()
            .min_w_0()
            .flex_1()
            .when(!patch.enabled, |el| el.opacity(0.55))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.5))
                            .font_weight(FontWeight::MEDIUM)
                            .letter_spacing(-0.01)
                            .text_color(p.ink)
                            .child(patch.name.clone()),
                    )
                    .children(size_label.map(|label| {
                        div()
                            .flex_shrink_0()
                            .font_family("Consolas")
                            .text_size(px(11.5))
                            .text_color(p.ink_tertiary)
                            .child(label)
                    })),
            )
            .child(div().mt(px(2.)).child(note));

        let remove = inline_icon_button(
            ElementId::Name(format!("patch-remove-{}", patch.id).into()),
            IconName::Trash,
            14.,
            InlineIconTone::Danger,
            p,
        )
        .opacity(0.)
        .group_hover(group.clone(), |s| s.opacity(1.))
        .on_click(cx.listener(move |this, _, _, cx| {
            let task = this
                .config
                .update(cx, |c, cx| c.remove_patch(&remove_id, cx));
            this.track_overlay(task, cx);
        }));
        let toggle = LiquidToggle::new(
            ElementId::Name(format!("patch-toggle-{}", patch.id).into()),
            patch.enabled,
        )
        .on_change(cx.listener(move |this, &enabled, _, cx| {
            let task = this
                .config
                .update(cx, |c, cx| c.toggle_patch(&toggle_id, enabled, cx));
            this.track_overlay(task, cx);
        }));

        div()
            .id(ElementId::Name(format!("patch-row-{}", patch.id).into()))
            .group(group)
            .flex()
            .min_h(px(60.))
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py(px(10.))
            .when(!last, |el| el.border_b_1().border_color(p.settings_divider))
            .drag_over::<PatchDrag>(move |s, _, _, _| s.bg(accent))
            .on_drop(cx.listener(move |this, drag: &PatchDrag, _, cx| {
                if let Some(task) = this
                    .config
                    .update(cx, |c, cx| c.move_patch(drag.from, ix, cx))
                {
                    this.track_overlay(task, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .flex_1()
                    .items_center()
                    .gap(px(10.))
                    .child(handle)
                    .child(info),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .child(remove)
                    .child(toggle),
            )
    }

    fn candidate_row(
        &self,
        ix: usize,
        candidate: &PatchRootCandidate,
        selected: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let (accent, hover) = (p.apple_blue, p.recessed);
        let title = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap_1()
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.ink)
            .child(div().min_w_0().truncate().child(root_label(candidate)))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(p.ink_tertiary)
                    .child(Icon::new(IconName::ArrowRight).size(px(12.))),
            )
            .child(div().min_w_0().truncate().child(mount_label(candidate)))
            .when(ix == 0, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .ml_1()
                        .px(px(6.))
                        .rounded_full()
                        .bg(accent.opacity(0.12))
                        .text_size(px(11.))
                        .text_color(accent)
                        .child("推荐"),
                )
            });
        let stats = format!(
            "替换 {} 个 · 新增 {} 个文件{}",
            candidate.overwrite_count,
            candidate.added_count,
            match candidate.excluded.len() {
                0 => String::new(),
                n => format!(" · 忽略 {n} 个说明文档"),
            }
        );
        div()
            .id(("patch-root-option", ix))
            .flex()
            .items_start()
            .gap(px(10.))
            .px_3()
            .py(px(10.))
            .rounded(px(16.))
            .border_1()
            .border_color(if selected { accent } else { p.settings_divider })
            .cursor_pointer()
            .map(|el| {
                if selected {
                    el.bg(accent.opacity(0.08))
                } else {
                    el.hover(move |s| s.bg(hover))
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| this.select_root(ix, cx)))
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(2.))
                    .text_color(if selected { accent } else { p.ink_tertiary })
                    .child(
                        Icon::new(if selected {
                            IconName::CircleDot
                        } else {
                            IconName::Circle
                        })
                        .size(px(16.)),
                    ),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(title)
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.ink_secondary)
                            .child(stats),
                    )
                    .children(candidate.samples.iter().map(|sample| {
                        div()
                            .truncate()
                            .font_family("Consolas")
                            .text_size(px(11.))
                            .line_height(relative(1.4))
                            .text_color(p.ink_tertiary)
                            .child(sample.clone())
                    })),
            )
    }

    /// 补丁根目录选择弹窗（由设置模态框在顶层渲染，以覆盖整个窗口）。
    pub fn render_root_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let choice = self.root_choice.value()?;
        let p = Palette::get(cx);
        let committing = choice.committing;
        let candidates = &choice.draft.detection.candidates;

        let list = div()
            .id("patch-root-options")
            .mt_3()
            .max_h(px(340.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .children(candidates.iter().enumerate().map(|(ix, candidate)| {
                self.candidate_row(ix, candidate, ix == choice.selected, &p, cx)
            }))
            .into_any_element();

        let buttons = vec![
            dialog_button(
                "patch-root-cancel",
                "取消导入",
                DialogTone::Secondary,
                committing,
                &p,
            )
            .when(!committing, |el| {
                el.on_click(cx.listener(|this, _, _, cx| this.cancel_root_choice(cx)))
            })
            .tap_scale(TAP_SCALE_PILL)
            .into_any_element(),
            dialog_button(
                "patch-root-confirm",
                if committing { "导入中..." } else { "导入" },
                DialogTone::Primary,
                committing,
                &p,
            )
            .when(!committing, |el| {
                el.on_click(cx.listener(|this, _, _, cx| this.confirm_root_choice(cx)))
            })
            .tap_scale(TAP_SCALE_PILL)
            .into_any_element(),
        ];

        Some(
            AlertDialog {
                id: "patch-root-dialog",
                open: self.root_choice.is_open(),
                priority: 6,
                title: "选择补丁位置".into(),
                description: format!(
                    "无法自动确定「{}」中要应用的内容，请选择对应的补丁文件夹及目标位置：",
                    choice.draft.input.name
                )
                .into(),
                extra: vec![list],
                buttons,
            }
            .render_with_width(
                480.,
                &p,
                cx.listener(|this, _, _, cx| this.cancel_root_choice(cx)),
            ),
        )
    }
}

impl Render for PatchesSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let patches = self.config.read(cx).patches.clone();
        let enabled = patches.iter().filter(|p| p.enabled).count();
        let drop_bg = p.apple_blue.opacity(0.08);

        let import_zone = div()
            .id("patch-import-zone")
            .flex()
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop_bg))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.import_paths(paths.paths().to_vec(), cx);
            }))
            .child(self.import_button(
                "patch-import-folder",
                IconName::FolderPlus,
                "导入文件夹",
                &p,
                |this, cx| this.import_folder(cx),
                cx,
            ))
            .child(div().w(px(1.)).bg(p.settings_divider))
            .child(self.import_button(
                "patch-import-archive",
                IconName::FileArchive,
                "导入压缩包",
                &p,
                |this, cx| this.import_archives(cx),
                cx,
            ));

        let import_group = SettingsGroup::new()
            .title("导入补丁")
            .feedback(self.feedback.as_ref())
            .footer("支持导入补丁文件夹或压缩包，也可直接拖放至此处。")
            .row(import_zone)
            .build(&p);

        let count = patches.len();
        let stack_body = if patches.is_empty() {
            empty_state_compact("暂无已导入的补丁", &p)
        } else {
            div().flex().flex_col().children(
                patches
                    .iter()
                    .enumerate()
                    .map(|(ix, patch)| self.patch_row(ix, patch, ix + 1 == count, &p, cx)),
            )
        };
        let stack_group = SettingsGroup::new()
            .title("已导入补丁")
            .header_right(format!("已启用 {enabled} / {count}"))
            .feedback(self.stack_feedback.as_ref())
            .footer("拖动左侧图标可调整生效顺序，排在前面的补丁优先；关闭或移除后会自动还原游戏原文件。")
            .row(stack_body)
            .build(&p);

        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(import_group)
            .child(stack_group)
    }
}

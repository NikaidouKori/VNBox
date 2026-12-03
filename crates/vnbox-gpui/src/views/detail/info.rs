//! 详情页下方信息区：游戏简介（支持 AI 翻译 / 还原原文）与详细信息卡片。

use crate::ui::icon::Icon;
use gpui::{
    Context, Div, FontWeight, Hsla, SharedString, Stateful, Task, div, prelude::*, px, relative,
};
use gpui_kit::assets::IconName;
use vnbox_core::services::library::UpdateGameMetadataInput;

use super::{GameDetailView, page_container};
use crate::gpui_tokio::Tokio;
use crate::state::library::status_label;
use crate::ui::surfaces::frosted_elevated;
use crate::ui::theme::Palette;
use crate::ui::toast::{ToastTone, toast};
use crate::utils::{format_bytes, format_playtime, format_unix_date};
use vnbox_core::llm::translate_description;
use vnbox_core::util::is_chinese_text;

/// 简介翻译状态：翻译前的原文用于「还原原文」，并记录对应译文快照以防外部修改简介后误覆盖。
#[derive(Default)]
pub struct Translation {
    translating: bool,
    restoring: bool,
    original: Option<String>,
    translated: Option<String>,
    task: Option<Task<()>>,
}

impl Translation {
    fn is_busy(&self) -> bool {
        self.translating || self.restoring
    }
}

fn non_empty_or(value: Option<&str>, fallback: &'static str) -> String {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

impl GameDetailView {
    /// 当库中的简介被外部修改或重新刮削、不再匹配当前译文快照时，自动清空旧原文。
    pub(super) fn sync_translation_snapshot(&mut self, cx: &Context<Self>) {
        let Some(expected) = self.translation.translated.as_deref() else {
            return;
        };
        let current = self
            .library
            .read(cx)
            .find_game(&self.game_id)
            .and_then(|g| g.game.description.as_deref())
            .map(str::trim);
        if current != Some(expected) {
            self.translation.original = None;
            self.translation.translated = None;
        }
    }
    fn save_description(
        &self,
        description: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let patch = UpdateGameMetadataInput {
            description: Some(description),
            ..Default::default()
        };
        self.library.update(cx, |l, cx| {
            l.update_metadata(self.game_id.clone(), patch, cx)
        })
    }

    pub(super) fn translate_description(&mut self, cx: &mut Context<Self>) {
        let Some(game) = self
            .library
            .read(cx)
            .find_game(&self.game_id)
            .map(|g| g.game.clone())
        else {
            return;
        };
        let current = game
            .description
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string();
        if current.is_empty()
            || self.translation.is_busy()
            || self
                .library
                .read(cx)
                .is_translating_description(&self.game_id)
        {
            return;
        }
        let source = self
            .translation
            .original
            .clone()
            .unwrap_or_else(|| current.clone());
        let source_for_job = source.clone();
        let ai = self.settings.read(cx).settings.ai.clone();
        let title = game.title;
        self.translation.translating = true;
        cx.notify();

        let job = Tokio::spawn(cx, async move {
            translate_description(&source_for_job, &ai, &title).await
        });
        self.translation.task = Some(cx.spawn(async move |this, cx| {
            let translated = job.await.and_then(|result| result);
            enum SaveOutcome {
                Saved(String),
                Stale,
                Failed(String),
            }
            let outcome = match translated {
                Ok(text) => {
                    let snapshot = text.trim().to_string();
                    match this.update(cx, |this, cx| {
                        let still_same = this
                            .library
                            .read(cx)
                            .find_game(&this.game_id)
                            .and_then(|g| g.game.description.as_deref())
                            .map(str::trim)
                            == Some(current.as_str());
                        still_same.then(|| this.save_description(text, cx))
                    }) {
                        Ok(Some(task)) => match task.await {
                            Ok(()) => SaveOutcome::Saved(snapshot),
                            Err(err) => SaveOutcome::Failed(err),
                        },
                        Ok(None) => SaveOutcome::Stale,
                        Err(err) => SaveOutcome::Failed(err.to_string()),
                    }
                }
                Err(err) => SaveOutcome::Failed(err),
            };
            let _ = this.update(cx, |this, cx| {
                this.translation.translating = false;
                match outcome {
                    SaveOutcome::Saved(snapshot) => {
                        this.translation.original = Some(source);
                        this.translation.translated = Some(snapshot);
                        toast(cx, ToastTone::Success, "简介翻译完成");
                    }
                    SaveOutcome::Stale => {
                        toast(cx, ToastTone::Info, "简介已更新，已跳过本次翻译结果");
                    }
                    SaveOutcome::Failed(err) => {
                        toast(cx, ToastTone::Error, format!("翻译简介失败：{err}"));
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn restore_original_description(&mut self, cx: &mut Context<Self>) {
        let Some(original) = self.translation.original.clone() else {
            return;
        };
        if self.translation.is_busy()
            || self
                .library
                .read(cx)
                .is_translating_description(&self.game_id)
        {
            return;
        }
        self.translation.restoring = true;
        cx.notify();
        let save = self.save_description(original, cx);
        self.translation.task = Some(cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| {
                this.translation.restoring = false;
                match result {
                    Ok(()) => {
                        this.translation.original = None;
                        this.translation.translated = None;
                        toast(cx, ToastTone::Info, "已还原简介原文");
                    }
                    Err(err) => toast(cx, ToastTone::Error, format!("还原简介失败：{err}")),
                }
                cx.notify();
            });
        }));
    }

    fn panel(&self, p: &Palette) -> Div {
        frosted_elevated(div().flex().flex_col().rounded(px(16.)).p_6(), p).shadow_none()
    }

    fn panel_title(&self, text: &'static str, p: &Palette) -> Div {
        div()
            .text_size(px(15.))
            .font_weight(FontWeight::SEMIBOLD)
            .line_height(relative(1.35))
            .letter_spacing(-0.01)
            .text_color(p.ink)
            .child(text)
    }

    fn text_action(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        accent: bool,
        disabled: bool,
        p: &Palette,
    ) -> Stateful<Div> {
        let (hover_bg, ink) = (p.recessed_hover, p.ink);
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded_full()
            .px(px(10.))
            .py_1()
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if accent {
                p.ink_secondary
            } else {
                p.ink_tertiary
            })
            .map(|el| {
                if disabled {
                    el.opacity(0.5).cursor_not_allowed()
                } else {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(hover_bg).text_color(ink))
                }
            })
            .child(Icon::new(icon).size(px(14.)))
            .child(label)
    }

    fn render_overview(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let Some(item) = self.library.read(cx).find_game(&self.game_id) else {
            return div();
        };
        let game = &item.game;
        let description = game
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or_default();
        let can_translate = !description.is_empty() && !is_chinese_text(description);
        let translating = self.translation.translating
            || self
                .library
                .read(cx)
                .is_translating_description(&self.game_id);
        let busy = translating || self.translation.restoring;
        let has_original = self.translation.original.is_some();

        let body: SharedString = if description.is_empty() {
            "暂无剧情简介，可在游戏设置中获取游戏资料补充。".into()
        } else {
            description.to_string().into()
        };

        let actions = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .when(has_original, |el| {
                el.child(
                    self.text_action(
                        "detail-restore-desc",
                        IconName::RotateCcw,
                        if self.translation.restoring {
                            "还原中…"
                        } else {
                            "还原原文"
                        },
                        false,
                        busy,
                        p,
                    )
                    .when(!busy, |el| {
                        el.on_click(
                            cx.listener(|this, _, _, cx| this.restore_original_description(cx)),
                        )
                    }),
                )
            })
            .when(can_translate, |el| {
                el.child(
                    self.text_action(
                        "detail-translate-desc",
                        if translating {
                            IconName::LoaderCircle
                        } else {
                            IconName::Languages
                        },
                        if translating {
                            "翻译中…"
                        } else {
                            "翻译"
                        },
                        true,
                        busy,
                        p,
                    )
                    .when(!busy, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.translate_description(cx)))
                    }),
                )
            });

        self.panel(p)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(self.panel_title("游戏简介", p))
                    .when(can_translate || has_original, |el| el.child(actions)),
            )
            .child(
                div()
                    .mt_3()
                    .text_size(px(14.))
                    .line_height(relative(1.625))
                    .text_color(p.ink_secondary)
                    .child(body),
            )
    }

    fn render_metadata(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let Some(item) = self.library.read(cx).find_game(&self.game_id) else {
            return div();
        };
        let game = &item.game;
        let entries: [(IconName, &str, String, bool); 9] = [
            (
                IconName::CircleDot,
                "游玩状态",
                status_label(game.status).into(),
                false,
            ),
            (
                IconName::Tag,
                "开发商 / 会社",
                non_empty_or(game.developer.as_deref(), "未知"),
                false,
            ),
            (
                IconName::Calendar,
                "发售日期",
                non_empty_or(game.release_date.as_deref(), "未记录"),
                true,
            ),
            (
                IconName::Clock,
                "累计游玩",
                format_playtime(self.total_play_seconds(cx)),
                true,
            ),
            (
                IconName::Calendar,
                "最近游玩",
                format_unix_date(game.last_played_at),
                true,
            ),
            (
                IconName::Cpu,
                "游戏引擎",
                non_empty_or(game.engine.as_deref(), "未识别"),
                false,
            ),
            (
                IconName::Globe,
                "支持语言",
                non_empty_or(game.language.as_deref(), "日语"),
                false,
            ),
            (
                IconName::HardDrive,
                "本地占用",
                format_bytes(game.disk_size_bytes).unwrap_or_else(|| "未统计".into()),
                true,
            ),
            (
                IconName::Folder,
                "安装位置",
                non_empty_or(Some(game.install_dir.as_str()), "未关联本地文件夹"),
                true,
            ),
        ];
        let last = entries.len() - 1;
        let divider: Hsla = p.settings_divider;

        self.panel(p).child(self.panel_title("详细信息", p)).child(
            div()
                .mt_4()
                .flex()
                .flex_col()
                .children(entries.into_iter().enumerate().map(
                    |(ix, (icon, label, value, mono))| {
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap_4()
                            .when(ix > 0, |el| el.pt(px(10.)))
                            .when(ix < last, |el| {
                                el.pb(px(10.)).border_b_1().border_color(divider)
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap_2()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.ink_secondary)
                                    .child(Icon::new(icon).size(px(14.)).text_color(p.ink_tertiary))
                                    .child(label),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_right()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.ink)
                                    .when(mono, |el| el.font_family("Consolas"))
                                    .child(SharedString::from(value)),
                            )
                    },
                )),
        )
    }

    /// 简介与详细信息双栏（宽屏）/ 单栏（窄屏）布局。
    pub(super) fn render_info(&self, viewport_width: f32, p: &Palette, cx: &Context<Self>) -> Div {
        let wide = viewport_width >= 1024.;
        let columns = div().flex().gap_5().when(!wide, |el| el.flex_col());
        let columns = if wide {
            columns
                .child(self.render_overview(p, cx).w(relative(7. / 12.)))
                .child(self.render_metadata(p, cx).w(relative(5. / 12.)))
        } else {
            columns
                .child(self.render_overview(p, cx))
                .child(self.render_metadata(p, cx))
        };
        page_container(viewport_width).pb(px(64.)).child(columns)
    }
}

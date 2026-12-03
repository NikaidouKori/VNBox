//! 手动编辑游戏元数据并写入数据库。

use crate::ui::input::{InputEvent, InputState, TextareaState};
use gpui::{
    AppContext as _, Context, Entity, IntoElement, Render, Subscription, Window, div, prelude::*,
    px,
};
use gpui_kit::assets::IconName;
use vnbox_core::models::TagSource;
use vnbox_core::services::library::{GameWithTags, UpdateGameMetadataInput};

use crate::state::library::LibraryState;
use crate::ui::settings::{
    ActionTone, Feedback, InlineIconTone, PillActionState, SettingsActionRow, SettingsGroup,
    boxed_input, inline_icon_button, inline_input, inline_textarea, pill_action, settings_row,
    settings_row_vertical, tag_chip,
};
use crate::ui::theme::Palette;
use crate::utils::pick_file;
use vnbox_core::media::is_supported_image_path;

/// 文本字段：(标题, 占位提示, 是否等宽)。
const BASIC_FIELDS: [(&str, &str, bool); 6] = [
    ("游戏标题", "输入显示标题", false),
    ("原名 / 副标题", "日文原名或副标题", false),
    ("开发商 / 会社", "例如：Key / TYPE-MOON", false),
    ("发售日期", "例如：2024-01-01", true),
    ("游戏引擎", "例如：吉里吉里", false),
    ("支持语言", "例如：简体中文 / 日语", false),
];

/// 与数据库中当前值对应的元数据快照，用于检测外部更新（刮削 / 重置）。
#[derive(Clone, PartialEq, Default)]
struct Snapshot {
    basic: [String; 6],
    description: String,
    tags: Vec<String>,
    cover: String,
    fanart: String,
}

impl Snapshot {
    fn of(item: &GameWithTags) -> Self {
        let game = &item.game;
        let opt = |value: &Option<String>| value.clone().unwrap_or_default();
        Self {
            basic: [
                game.title.clone(),
                opt(&game.original_title),
                opt(&game.developer),
                opt(&game.release_date),
                opt(&game.engine),
                opt(&game.language),
            ],
            description: opt(&game.description),
            tags: item.tags.clone(),
            cover: opt(&game.cover_path),
            fanart: opt(&game.bg_path),
        }
    }
}

pub struct ManualPanel {
    game_id: String,
    library: Entity<LibraryState>,
    basic: Vec<Entity<InputState>>,
    description: Entity<TextareaState>,
    new_tag: Entity<InputState>,
    cover: Entity<InputState>,
    fanart: Entity<InputState>,
    tags: Vec<String>,
    synced: Snapshot,
    feedback: Option<Feedback>,
    saving: bool,
    _subscriptions: Vec<Subscription>,
}

impl ManualPanel {
    pub fn new(
        game_id: String,
        library: Entity<LibraryState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let basic: Vec<_> = BASIC_FIELDS
            .iter()
            .map(|(_, placeholder, _)| {
                cx.new(|cx| InputState::new(window, cx).placeholder(*placeholder))
            })
            .collect();
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .placeholder("输入剧情简介...")
        });
        let new_tag = cx.new(|cx| InputState::new(window, cx).placeholder("输入标签，按回车添加"));
        let cover =
            cx.new(|cx| InputState::new(window, cx).placeholder("选择本地图片或输入图片地址"));
        let fanart =
            cx.new(|cx| InputState::new(window, cx).placeholder("选择本地图片或输入图片地址"));
        let subscriptions = vec![
            cx.subscribe_in(
                &new_tag,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.add_tag(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            ),
            cx.observe_in(&library, window, |this, _, window, cx| {
                this.sync_from_library(window, cx);
            }),
        ];
        let mut panel = Self {
            game_id,
            library,
            basic,
            description,
            new_tag,
            cover,
            fanart,
            tags: Vec::new(),
            synced: Snapshot::default(),
            feedback: None,
            saving: false,
            _subscriptions: subscriptions,
        };
        panel.sync_from_library(window, cx);
        panel
    }

    /// 数据库中的元数据发生变化（刮削应用、保存）时，用最新值刷新整个表单。
    fn sync_from_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self
            .library
            .read(cx)
            .find_game(&self.game_id)
            .map(Snapshot::of)
        else {
            return;
        };
        if snapshot != self.synced {
            self.fill(snapshot, window, cx);
        }
    }

    fn fill(&mut self, snapshot: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        for (input, value) in self.basic.iter().zip(&snapshot.basic) {
            input.update(cx, |i, cx| i.set_value(value.clone(), window, cx));
        }
        self.description.update(cx, |i, cx| {
            i.set_value(snapshot.description.clone(), window, cx)
        });
        self.cover
            .update(cx, |i, cx| i.set_value(snapshot.cover.clone(), window, cx));
        self.fanart
            .update(cx, |i, cx| i.set_value(snapshot.fanart.clone(), window, cx));
        self.tags = snapshot.tags.clone();
        self.synced = snapshot;
        cx.notify();
    }

    fn add_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tag = self.new_tag.read(cx).value().trim().to_string();
        if tag.is_empty() {
            return;
        }
        if !self.tags.contains(&tag) {
            self.tags.push(tag);
        }
        self.new_tag
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn pick_image(&mut self, target: Entity<InputState>, window: &Window, cx: &mut Context<Self>) {
        let picked = pick_file(cx, "选择图片");
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = picked.await else { return };
            if !is_supported_image_path(&path) {
                let _ = this.update(cx, |this, cx| {
                    this.feedback = Some(Feedback::error("不支持该文件格式，请选择图片文件。"));
                    cx.notify();
                });
                return;
            }
            let _ = target.update_in(cx, |input, window, cx| {
                input.set_value(path.to_string_lossy().into_owned(), window, cx)
            });
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let [
            title,
            original_title,
            developer,
            release_date,
            engine,
            language,
        ] = [0, 1, 2, 3, 4, 5].map(|ix| text(&self.basic[ix]));
        if title.is_empty() {
            self.feedback = Some(Feedback::error("游戏标题不能为空。"));
            cx.notify();
            return;
        }
        let patch = UpdateGameMetadataInput {
            title: Some(title),
            original_title: Some(original_title),
            developer: Some(developer),
            release_date: Some(release_date),
            engine: Some(engine),
            language: Some(language),
            description: Some(self.description.read(cx).value().trim().to_string()),
            tags: Some(self.tags.clone()),
            tag_source: Some(TagSource::User),
            cover_path: Some(text(&self.cover)),
            bg_path: Some(text(&self.fanart)),
            ..Default::default()
        };
        self.saving = true;
        self.feedback = None;
        let save = self.library.update(cx, |l, cx| {
            l.update_metadata(self.game_id.clone(), patch, cx)
        });
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                this.feedback = Some(match result {
                    Ok(()) => Feedback::success("已保存游戏资料。"),
                    Err(err) => Feedback::error(format!("保存失败：{err}")),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self
            .library
            .read(cx)
            .find_game(&self.game_id)
            .map(Snapshot::of)
        {
            self.fill(snapshot, window, cx);
            self.feedback = Some(Feedback::success("已还原修改。"));
        }
    }

    fn media_row(
        &self,
        title: &'static str,
        id: &'static str,
        field: &Entity<InputState>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let target = field.clone();
        settings_row(
            title,
            None,
            div()
                .flex()
                .min_w_0()
                .flex_1()
                .items_center()
                .gap_2()
                .child(inline_input(field, true, false, p))
                .child(
                    inline_icon_button(id, IconName::Image, 14., InlineIconTone::Default, p)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.pick_image(target.clone(), window, cx)
                        })),
                ),
            p,
        )
    }
}

impl Render for ManualPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);

        let basic_group =
            SettingsGroup::new()
                .title("基本信息")
                .rows(
                    BASIC_FIELDS
                        .iter()
                        .zip(&self.basic)
                        .map(|((title, _, mono), input)| {
                            settings_row(*title, None, inline_input(input, *mono, false, &p), &p)
                        }),
                );

        let tag_chips =
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(self.tags.iter().enumerate().map(|(ix, tag)| {
                    let tag_name = tag.clone();
                    tag_chip(
                        ("manual-tag-remove", ix),
                        tag.clone(),
                        cx.listener(move |this, _, _, cx| {
                            this.tags.retain(|t| *t != tag_name);
                            cx.notify();
                        }),
                        &p,
                    )
                }));
        let can_add = !self.new_tag.read(cx).value().trim().is_empty();
        let add_button = pill_action(
            "manual-tag-add",
            "添加",
            Some(IconName::Plus),
            if can_add {
                PillActionState::Primary
            } else {
                PillActionState::Busy
            },
            &p,
        )
        .when(can_add, |el| {
            el.on_click(cx.listener(|this, _, window, cx| this.add_tag(window, cx)))
        });
        let tag_body = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .when(!self.tags.is_empty(), |el| el.child(tag_chips))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(boxed_input(&self.new_tag, &p))
                    .child(add_button),
            );
        let tags_group = SettingsGroup::new()
            .title("标签与剧情简介")
            .row(settings_row_vertical("标签", None, tag_body, &p))
            .row(settings_row_vertical(
                "游戏简介",
                None,
                inline_textarea(&self.description, 96., false, &p),
                &p,
            ));

        let media_group = SettingsGroup::new()
            .title("封面与横幅")
            .row(self.media_row("封面图", "manual-pick-cover", &self.cover, &p, cx))
            .row(self.media_row("横幅图", "manual-pick-fanart", &self.fanart, &p, cx));

        let actions_group = SettingsGroup::new()
            .feedback(self.feedback.as_ref())
            .row(
                SettingsActionRow::new(
                    "manual-save",
                    if self.saving {
                        "正在保存..."
                    } else {
                        "保存资料修改"
                    },
                )
                .loading(self.saving)
                .build(&p)
                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            )
            .row(
                SettingsActionRow::new("manual-revert", "放弃修改")
                    .tone(ActionTone::Danger)
                    .disabled(self.saving)
                    .build(&p)
                    .when(!self.saving, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| this.revert(window, cx)))
                    }),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(basic_group.build(&p))
            .child(tags_group.build(&p))
            .child(media_group.build(&p))
            .child(actions_group.build(&p))
    }
}

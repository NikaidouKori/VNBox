//! 「基础」页：转区 / AI 悬浮窗与自定义启动路径、参数。

use crate::ui::input::InputState;
use gpui::{
    Context, Div, Entity, IntoElement, Render, SharedString, Subscription, Window, div, prelude::*,
    px,
};
use gpui_kit::assets::IconName;

use super::bound::BoundField;
use crate::state::game_config::{GameConfigState, LaunchSettings};
use crate::ui::settings::{
    Dropdown, InlineIconTone, LiquidToggle, PopoverItem, SelectOption, SettingsGroup,
    inline_icon_button, inline_input, settings_row,
};
use crate::ui::theme::Palette;
use crate::utils::pick_file;

const fn opt(value: &'static str, label: &'static str, description: &'static str) -> SelectOption {
    SelectOption {
        value,
        label,
        description: Some(description),
    }
}

const LOCALE_PROFILES: [SelectOption; 5] = [
    opt("ja-JP", "日语（默认）", "适用于大多数日文游戏"),
    opt(
        "ja-JP-admin",
        "日语（管理员）",
        "以管理员权限在日语环境运行",
    ),
    opt("zh-TW", "繁体中文（台湾）", "适用于繁体中文游戏"),
    opt("ko-KR", "韩语（韩国）", "适用于韩文游戏"),
    opt("en-US", "英语（美国）", "适用于英文游戏"),
];

fn static_items(options: &[SelectOption]) -> Vec<PopoverItem> {
    options.iter().map(Into::into).collect()
}

/// 依赖某个总开关的子设置行：开关关闭时半透明显示并屏蔽交互。
fn dependent(row: Div, enabled: bool) -> Div {
    if enabled {
        row
    } else {
        row.relative()
            .opacity(0.5)
            .child(div().absolute().inset_0().occlude().cursor_not_allowed())
    }
}

pub struct BasicSection {
    config: Entity<GameConfigState>,
    executable: BoundField<InputState>,
    launch_args: BoundField<InputState>,
    _subscription: Subscription,
}

impl BasicSection {
    pub fn new(
        config: Entity<GameConfigState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let executable = BoundField::new(
            &config,
            |s: InputState| s.placeholder("选择或输入游戏启动程序位置"),
            |c| &c.launch.executable_path,
            |c, v, cx| c.update_launch(|l| l.executable_path = v, cx),
            window,
            cx,
        );
        let launch_args = BoundField::new(
            &config,
            |s: InputState| s.placeholder("留空则按默认方式启动"),
            |c| &c.launch.launch_args,
            |c, v, cx| c.update_launch(|l| l.launch_args = v, cx),
            window,
            cx,
        );
        let subscription = cx.observe(&config, |_, _, cx| cx.notify());
        Self {
            config,
            executable,
            launch_args,
            _subscription: subscription,
        }
    }

    fn update(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut LaunchSettings)) {
        self.config.update(cx, |c, cx| c.update_launch(f, cx));
    }

    fn pick_executable(&mut self, cx: &mut Context<Self>) {
        let picked = pick_file(cx, "选择启动程序");
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await else { return };
            let path = path.to_string_lossy().into_owned();
            let _ = this.update(cx, |this, cx| this.update(cx, |l| l.executable_path = path));
        })
        .detach();
    }
}

impl Render for BasicSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let launch = self.config.read(cx).launch.clone();

        let toggle_row = |id: &'static str,
                          title: &'static str,
                          checked: bool,
                          apply: fn(&mut LaunchSettings, bool)| {
            settings_row(
                title,
                None,
                LiquidToggle::new(id, checked).on_change(cx.listener(move |this, &next, _, cx| {
                    this.update(cx, |l| apply(l, next));
                })),
                &p,
            )
        };

        let locale_group = SettingsGroup::new()
            .title("语言环境兼容")
            .row(toggle_row(
                "game-toggle-le",
                "启用日语环境运行",
                launch.locale_emulator,
                |l, v| l.locale_emulator = v,
            ))
            .row(dependent(
                settings_row(
                    "目标语言",
                    None,
                    Dropdown::new(
                        "game-le-profile",
                        static_items(&LOCALE_PROFILES),
                        launch.le_profile.clone(),
                    )
                    .on_change(cx.listener(
                        |this, value: &SharedString, _, cx| {
                            this.update(cx, |l| l.le_profile = value.to_string());
                        },
                    )),
                    &p,
                ),
                launch.locale_emulator,
            ))
            .build(&p);

        let exe_row = settings_row(
            "启动程序",
            None,
            div()
                .flex()
                .min_w_0()
                .flex_1()
                .items_center()
                .gap_2()
                .child(inline_input(&self.executable.field, true, false, &p))
                .child(
                    inline_icon_button(
                        "game-pick-exe",
                        IconName::FolderOpen,
                        14.,
                        InlineIconTone::Default,
                        &p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.pick_executable(cx))),
                ),
            &p,
        );
        let path_group = SettingsGroup::new()
            .title("启动设置")
            .row(exe_row)
            .row(settings_row(
                "附加启动选项",
                None,
                inline_input(&self.launch_args.field, true, false, &p),
                &p,
            ))
            .build(&p);

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(locale_group)
            .child(path_group)
    }
}

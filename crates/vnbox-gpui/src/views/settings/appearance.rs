use std::path::Path;
use std::sync::Arc;

use crate::ui::icon::Icon;
use crate::ui::input::InputState;
use gpui::{
    Context, Div, Entity, ExternalPaths, FontWeight, ObjectFit, Render, SharedString, Subscription,
    Window, div, img, prelude::*, px, rgb,
};
use gpui_kit::assets::IconName;
use vnbox_core::services::app_settings::AppearanceAssetKind;

use super::bound_input::BoundInput;
use crate::state::appearance::{AppearanceState, ThemePreference};
use crate::state::settings::SettingsState;
use crate::ui::settings::{
    ActionTone, LiquidToggle, SettingsActionRow, SettingsGroup, inline_input, settings_row,
};
use crate::ui::surfaces::orb_placeholder;
use crate::ui::theme::Palette;

const APPEARANCE_CARDS: [(ThemePreference, &str); 3] = [
    (ThemePreference::Light, "浅色"),
    (ThemePreference::Dark, "深色"),
    (ThemePreference::System, "自动"),
];

pub struct AppearanceSection {
    settings: Entity<SettingsState>,
    appearance: Entity<AppearanceState>,
    install_dir: BoundInput<InputState>,
    _subscriptions: [Subscription; 2],
}

impl AppearanceSection {
    pub fn new(
        settings: Entity<SettingsState>,
        appearance: Entity<AppearanceState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let install_dir = BoundInput::new(
            &settings,
            |s: InputState| s.placeholder(r"D:\Games\VisualNovels"),
            |s| &s.settings.appearance.default_install_dir,
            |s, v, cx| s.update_appearance(|a| a.default_install_dir = v, cx),
            window,
            cx,
        );
        let subscriptions = [
            cx.observe(&appearance, |_, _, cx| cx.notify()),
            cx.observe(&settings, |_, _, cx| cx.notify()),
        ];
        Self {
            settings,
            appearance,
            install_dir,
            _subscriptions: subscriptions,
        }
    }
}

struct MediaGroupSpec {
    kind: AppearanceAssetKind,
    title: &'static str,
    row_title: &'static str,
    status_text: SharedString,
    preview_path: Option<Arc<Path>>,
    preview_size: (f32, f32),
    choose_label: &'static str,
    replace_label: &'static str,
    reset_label: &'static str,
    footer: &'static str,
}

impl AppearanceSection {
    fn render_media_group(&self, spec: MediaGroupSpec, p: &Palette, cx: &Context<Self>) -> Div {
        let kind = spec.kind;
        let (w, h) = spec.preview_size;
        let drag_bg = p.apple_blue.opacity(0.08);
        let has_preview = spec.preview_path.is_some();
        let palette = *p;

        let preview_box = div()
            .relative()
            .flex_shrink_0()
            .w(px(w))
            .h(px(h))
            .overflow_hidden()
            .rounded(px(12.))
            .border_1()
            .border_color(p.glass_border_subtle)
            .bg(p.canvas)
            .map(move |el| match spec.preview_path {
                Some(path) => el.child(
                    img(path)
                        .size_full()
                        .rounded(px(11.))
                        .object_fit(ObjectFit::Cover)
                        .with_fallback(move || {
                            orb_placeholder(&palette)
                                .rounded(px(11.))
                                .child(
                                    Icon::new(IconName::Image)
                                        .size(px(16.))
                                        .text_color(palette.ink_tertiary),
                                )
                                .into_any_element()
                        }),
                ),
                None => el.child(
                    orb_placeholder(&palette).rounded(px(11.)).child(
                        Icon::new(IconName::Image)
                            .size(px(16.))
                            .text_color(palette.ink_tertiary),
                    ),
                ),
            });

        let preview_row = div()
            .id(("media-drop", kind as usize))
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .px_5()
            .py(px(14.))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drag_bg))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                if let Some(first) = paths.paths().first().cloned() {
                    this.appearance
                        .update(cx, |a, cx| a.set_asset_from_path(kind, first, cx));
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .text_color(p.ink)
                            .child(spec.row_title),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(p.ink_secondary)
                            .child(spec.status_text),
                    ),
            )
            .child(preview_box);

        let pick_row = SettingsActionRow::new(
            ("media-pick", kind as usize),
            if has_preview {
                spec.replace_label
            } else {
                spec.choose_label
            },
        )
        .build(p)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.appearance.update(cx, |a, cx| a.pick_asset(kind, cx));
        }));
        let reset_row = has_preview.then(|| {
            SettingsActionRow::new(("media-reset", kind as usize), spec.reset_label)
                .tone(ActionTone::Danger)
                .build(p)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.appearance.update(cx, |a, cx| a.clear_asset(kind, cx));
                }))
        });

        SettingsGroup::new()
            .title(spec.title)
            .footer(spec.footer)
            .row(preview_row)
            .row(pick_row)
            .rows(reset_row)
            .build(p)
    }
}

impl Render for AppearanceSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let appearance_state = self.appearance.read(cx);
        let theme_pref = appearance_state.theme_preference(cx);
        let bg_path = appearance_state.custom_background_path.clone();
        let cover_path = appearance_state.default_cover_path.clone();
        let fanart_path = appearance_state.default_fanart_path.clone();
        let bg_status: SharedString = if bg_path.is_some() {
            if appearance_state.analyzing_bg {
                "正在分析...".into()
            } else if let Some(is_dark) = appearance_state.detected_bg_dark {
                if is_dark {
                    "暗调壁纸"
                } else {
                    "亮调壁纸"
                }
                .into()
            } else {
                "自定义壁纸".into()
            }
        } else {
            "默认流光".into()
        };

        let appearance_cfg = self.settings.read(cx).settings.appearance.clone();

        let cards_row = div().grid().grid_cols(3).gap_4().px_6().py_5().children(
            APPEARANCE_CARDS.into_iter().map(|(pref, label)| {
                let selected = theme_pref == pref;
                div()
                    .id(("theme-card", pref as usize))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(16.))
                    .py_1()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.appearance
                            .update(cx, |a, cx| a.set_theme_preference(pref, cx));
                    }))
                    .child(
                        div()
                            .relative()
                            .h(px(72.))
                            .w_full()
                            .max_w(px(112.))
                            .overflow_hidden()
                            .rounded(px(14.))
                            .border(px(if selected { 2. } else { 1. }))
                            .border_color(if selected {
                                p.apple_blue
                            } else {
                                p.glass_border_subtle
                            })
                            .child(appearance_preview(pref, if selected { 12. } else { 13. })),
                    )
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(p.ink)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex()
                            .size(px(20.))
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .border_1()
                            .border_color(if selected {
                                p.apple_blue
                            } else {
                                p.ink_tertiary.opacity(0.55)
                            })
                            .when(selected, |el| {
                                el.bg(p.apple_blue).child(
                                    Icon::new(IconName::Check)
                                        .size(px(12.))
                                        .text_color(gpui::white()),
                                )
                            }),
                    )
            }),
        );

        let auto_theme_row = settings_row(
            "自动适配壁纸色调",
            None,
            LiquidToggle::new(
                "toggle-auto-theme",
                appearance_cfg.auto_theme_from_background,
            )
            .on_change(cx.listener(|this, &next, _, cx| {
                this.settings.update(cx, |s, cx| {
                    s.update_appearance(|a| a.auto_theme_from_background = next, cx);
                });
            })),
            &p,
        );

        let appearance_group = SettingsGroup::new()
            .title("外观")
            .footer("更换背景图时，将根据画面明暗自动切换深浅外观。")
            .row(cards_row)
            .row(auto_theme_row)
            .build(&p);

        let bg_group = self.render_media_group(
            MediaGroupSpec {
                kind: AppearanceAssetKind::Background,
                title: "背景图",
                row_title: "当前背景",
                status_text: bg_status,
                preview_path: bg_path,
                preview_size: (96., 56.),
                choose_label: "选择背景图...",
                replace_label: "更换背景图...",
                reset_label: "恢复默认背景",
                footer: "支持直接将图片拖放到上方区域更换。",
            },
            &p,
            cx,
        );

        let cover_status: SharedString = if cover_path.is_some() {
            "已设置"
        } else {
            "未设置"
        }
        .into();
        let cover_group = self.render_media_group(
            MediaGroupSpec {
                kind: AppearanceAssetKind::Cover,
                title: "默认游戏封面",
                row_title: "当前封面",
                status_text: cover_status,
                preview_path: cover_path,
                preview_size: (48., 64.),
                choose_label: "选择封面图...",
                replace_label: "更换封面图...",
                reset_label: "清除默认封面",
                footer: "游戏暂无封面时将显示此图片，支持拖放更换。",
            },
            &p,
            cx,
        );

        let fanart_status: SharedString = if fanart_path.is_some() {
            "已设置"
        } else {
            "未设置"
        }
        .into();
        let fanart_group = self.render_media_group(
            MediaGroupSpec {
                kind: AppearanceAssetKind::Fanart,
                title: "默认顶部横幅",
                row_title: "当前横幅",
                status_text: fanart_status,
                preview_path: fanart_path,
                preview_size: (96., 56.),
                choose_label: "选择横幅图...",
                replace_label: "更换横幅图...",
                reset_label: "清除默认横幅",
                footer: "游戏暂无横幅时将显示此图片，支持拖放更换。",
            },
            &p,
            cx,
        );

        let launch_group = SettingsGroup::new()
            .title("游戏库与启动")
            .footer("游戏退出后会自动记录本次游玩时长。")
            .row(settings_row(
                "启动游戏时最小化窗口",
                None,
                LiquidToggle::new(
                    "toggle-minimize-launch",
                    appearance_cfg.minimize_on_game_launch,
                )
                .on_change(cx.listener(|this, &next, _, cx| {
                    this.settings.update(cx, |s, cx| {
                        s.update_appearance(|a| a.minimize_on_game_launch = next, cx);
                    });
                })),
                &p,
            ))
            .row(settings_row(
                "默认安装文件夹",
                None,
                inline_input(&self.install_dir.field, true, false, &p),
                &p,
            ))
            .build(&p);

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(appearance_group)
            .child(bg_group)
            .child(cover_group)
            .child(fanart_group)
            .child(launch_group)
    }
}

fn appearance_preview(pref: ThemePreference, inner_radius: f32) -> Div {
    let light_swatch = (rgb(0xf2f2f7), gpui::white(), rgb(0x007aff).opacity(0.7));
    let dark_swatch = (rgb(0x141418), rgb(0x2c2c2e), rgb(0x0a84ff).opacity(0.8));

    let single = |(bg, bar, accent): (gpui::Rgba, gpui::Hsla, gpui::Hsla), is_light: bool| {
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_between()
            .rounded(px(inner_radius))
            .p_2()
            .bg(bg)
            .child(div().h(px(14.)).w_full().rounded(px(6.)).bg(bar))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().h(px(10.)).w_4_5().rounded(px(3.)).bg(if is_light {
                        gpui::white()
                    } else {
                        bar
                    }))
                    .child(div().h(px(10.)).w_3_5().rounded(px(3.)).bg(accent)),
            )
    };

    match pref {
        ThemePreference::Light => single(
            (light_swatch.0, light_swatch.1, light_swatch.2.into()),
            true,
        ),
        ThemePreference::Dark => single(
            (dark_swatch.0, dark_swatch.1.into(), dark_swatch.2.into()),
            false,
        ),
        ThemePreference::System => div()
            .size_full()
            .grid()
            .grid_cols(2)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .rounded_l(px(inner_radius))
                    .p_2()
                    .bg(light_swatch.0)
                    .child(
                        div()
                            .h(px(14.))
                            .w_full()
                            .rounded_l(px(6.))
                            .bg(light_swatch.1),
                    )
                    .child(div().h(px(10.)).w_4_5().rounded(px(3.)).bg(light_swatch.2)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .rounded_r(px(inner_radius))
                    .p_2()
                    .bg(dark_swatch.0)
                    .child(
                        div()
                            .h(px(14.))
                            .w_full()
                            .rounded_r(px(6.))
                            .bg(dark_swatch.1),
                    )
                    .child(div().h(px(10.)).w_4_5().rounded(px(3.)).bg(dark_swatch.2)),
            ),
    }
}

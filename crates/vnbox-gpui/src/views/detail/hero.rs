//! 详情页顶部横幅：Fanart 背景与标题、标签、操作胶囊栏。

use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::ui::icon::Icon;
use gpui::{
    AnyElement, Div, FontWeight, Hsla, ImageSource, IntoElement, ObjectFit, RenderImage,
    SharedString, div, img, prelude::*, px, relative,
};
use gpui_kit::assets::IconName;
use vnbox_core::models::GameStatus;

use super::{GameDetailView, page_container};
use crate::state::library::LibraryState;
use crate::ui::motion::TAP_SCALE_PILL;
use crate::ui::surfaces::{PillSize, orb_placeholder, pill_badge, pill_surface};
use crate::ui::tap::TapExt as _;
use crate::ui::theme::{DARK_CANVAS_RGB, LIGHT_CANVAS_RGB, Palette};
use crate::utils::{
    ImageRegion, LIGHT_LUMA_THRESHOLD, LumaGrid, build_vertical_fade_mask, format_playtime,
    hero_cache_path, read_hero_cache,
};

/// 左上角（返回按钮）、右上角（窗口控制栏）与底部（标题与操作栏）区域。
const TOP_LEFT_REGION: ImageRegion = ImageRegion {
    x: 0.,
    y: 0.,
    width: 0.35,
    height: 0.28,
};
const TOP_RIGHT_REGION: ImageRegion = ImageRegion {
    x: 0.65,
    y: 0.,
    width: 0.35,
    height: 0.28,
};
const BOTTOM_REGION: ImageRegion = ImageRegion {
    x: 0.,
    y: 0.55,
    width: 1.,
    height: 0.45,
};

/// 滚动超过该距离后，悬浮控件恢复为全局主题。
pub const HERO_SCROLL_THRESHOLD: f32 = 320.;

/// 全局缓存的浅/深主题 `1×512` 纵向透明渐变遮罩（各仅 2 KB，零运行时像素处理开销）。
fn hero_fade_mask(dark: bool) -> Arc<RenderImage> {
    static LIGHT_MASK: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static DARK_MASK: OnceLock<Arc<RenderImage>> = OnceLock::new();
    if dark {
        DARK_MASK
            .get_or_init(|| build_vertical_fade_mask(DARK_CANVAS_RGB))
            .clone()
    } else {
        LIGHT_MASK
            .get_or_init(|| build_vertical_fade_mask(LIGHT_CANVAS_RGB))
            .clone()
    }
}

/// 横幅来源标识：用于判断游戏独立横幅或全局默认横幅是否发生变更。
#[derive(Clone, PartialEq, Eq)]
pub enum HeroSource {
    Game(String),
    Default(Arc<Path>),
}

/// 横幅图片：同步绘制所需的 `RenderImage` 与已预计算的亮度网格。
/// `owned` 为 `true` 表示当前详情页独占该纹理，销毁或切换时需释放；共享全局默认横幅时为 `false`。
#[derive(Clone)]
pub struct HeroBackdrop {
    pub source: HeroSource,
    pub image: Arc<RenderImage>,
    pub owned: bool,
    luma: LumaGrid,
}

impl HeroBackdrop {
    /// 直接读取已预计算的 `.vnbg` 缓存，零解码构造横幅纹理与亮度网格。
    pub fn load_cached(app_data_dir: &Path, bg_source: &str) -> Option<Self> {
        let trimmed = bg_source.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (image, luma) = read_hero_cache(&hero_cache_path(app_data_dir, trimmed))?;
        Some(Self {
            source: HeroSource::Game(trimmed.to_string()),
            image,
            owned: true,
            luma,
        })
    }

    /// 复用 `AppearanceState` 常驻内存的全局默认横幅（零磁盘读取，退出详情页时不销毁纹理）。
    pub fn from_default((path, image, luma): &(Arc<Path>, Arc<RenderImage>, LumaGrid)) -> Self {
        Self {
            source: HeroSource::Default(path.clone()),
            image: image.clone(),
            owned: false,
            luma: luma.clone(),
        }
    }

    pub fn top_left_palette(&self, box_width: f32, box_height: f32, fallback: &Palette) -> Palette {
        self.overlay_palette(TOP_LEFT_REGION, box_width, box_height, fallback)
    }

    pub fn top_right_palette(
        &self,
        box_width: f32,
        box_height: f32,
        fallback: &Palette,
    ) -> Palette {
        self.overlay_palette(TOP_RIGHT_REGION, box_width, box_height, fallback)
    }

    pub fn bottom_palette(&self, box_width: f32, box_height: f32, fallback: &Palette) -> Palette {
        self.overlay_palette(BOTTOM_REGION, box_width, box_height, fallback)
    }

    /// 仅根据横幅对应可见区域的平均感知亮度决定局部亮/暗色主题，不受全局主题干扰。
    fn overlay_palette(
        &self,
        region: ImageRegion,
        box_width: f32,
        box_height: f32,
        fallback: &Palette,
    ) -> Palette {
        match self.luma.cover_region_luma(region, box_width, box_height) {
            Some(l) if l >= LIGHT_LUMA_THRESHOLD => Palette::light(),
            Some(_) => Palette::dark(),
            None => *fallback,
        }
    }
}

/// 页面内容的响应式横幅高度（对应 `sm:420 md:460`）。
pub fn hero_height(viewport_width: f32) -> f32 {
    match viewport_width {
        w if w >= 768. => 460.,
        w if w >= 640. => 420.,
        _ => 360.,
    }
}

impl GameDetailView {
    /// Layer 0：Fanart（缺省时为光斑占位）与底部 `256×256` 透明渐变遮罩。
    /// 底边停在 `height - 22px`（距下方信息卡片 `38px`），完全避开卡片 `shadow_lg` 向上延伸区，
    /// 避免 GPUI 中 `PolychromeSprite` 遮挡卡片阴影产生分界线。
    pub(super) fn render_backdrop(&self, height: f32, p: &Palette) -> Div {
        let backdrop_h = (height - 22.).max(0.);
        let media = match &self.hero {
            Some(hero) => img(ImageSource::Render(hero.image.clone()))
                .id("detail-hero-backdrop")
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => orb_placeholder(p).into_any_element(),
        };

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(backdrop_h))
            .overflow_hidden()
            .child(media)
            .child(
                // 向左右及底部略微外扩（由父容器 `.overflow_hidden()` 裁掉），
                // 避免 GPU 纹理图集边缘 0.5px 双线性采样混入透明间隔而在左右/底边漏出原图。
                div()
                    .absolute()
                    .bottom(px(-4.))
                    .left(px(-24.))
                    .right(px(-24.))
                    .h(px(backdrop_h * 0.60 + 4.))
                    .child(
                        img(ImageSource::Render(hero_fade_mask(p.dark)))
                            .id("detail-hero-fade-mask")
                            .size_full()
                            .object_fit(ObjectFit::Fill),
                    ),
            )
    }

    /// Layer 1：横幅底部的标题、标签与胶囊操作栏。
    /// 标题跟随横幅局部亮度 `title_p`，标签与操作胶囊采用 Clear Glass 并跟随过渡后的全局主题 `p`。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_hero_actions(
        &self,
        game_id: &str,
        height: f32,
        viewport_width: f32,
        title_p: &Palette,
        p: &Palette,
        cx: &gpui::Context<Self>,
    ) -> AnyElement {
        let library: &LibraryState = self.library.read(cx);
        let Some(item) = library.find_game(game_id) else {
            return div().into_any_element();
        };
        let game = &item.game;
        let runtime = self.runtime.read(cx);
        let (running, launching, stopping) = (
            runtime.is_running(game_id),
            runtime.is_launching(game_id),
            runtime.is_stopping(game_id),
        );
        let pending = if running { stopping } else { launching };
        let total_secs = self.total_play_seconds(cx);
        let narrow = viewport_width < 640.;

        let title = div()
            .text_size(px(if narrow { 28. } else { 36. }))
            .font_weight(FontWeight::BOLD)
            .line_height(relative(1.18))
            .letter_spacing(-0.025)
            .text_color(title_p.ink)
            .child(SharedString::from(game.title.clone()));

        let tags = div().flex().flex_wrap().gap_2().children(
            item.tags
                .iter()
                .map(|tag| pill_badge(PillSize::Sm, p).child(SharedString::from(tag.clone()))),
        );

        let icon = |name: IconName, color: Hsla| Icon::new(name).size(px(16.)).text_color(color);

        let launch_label = match (running, pending) {
            (true, true) => "正在结束...",
            (true, false) => "结束运行",
            (false, true) => "启动中...",
            (false, false) => "启动游戏",
        };
        let launch_icon = match (running, pending) {
            (_, true) => IconName::LoaderCircle,
            (true, false) => IconName::Square,
            (false, false) => IconName::Play,
        };

        let launch_id = game_id.to_string();
        let launch = pill_surface("detail-launch", PillSize::Lg, false, p)
            .child(icon(launch_icon, p.ink))
            .child(launch_label)
            .when(pending, |el| el.opacity(0.6).cursor_not_allowed())
            .when(!pending, |el| {
                el.on_click(cx.listener(move |this, _, _, cx| {
                    let id = launch_id.clone();
                    this.runtime.update(cx, |r, cx| {
                        if r.is_running(&id) {
                            r.stop(id, cx)
                        } else {
                            r.launch(id, cx)
                        }
                    });
                }))
            })
            .tap_scale(TAP_SCALE_PILL)
            .disabled(pending);

        let playtime = pill_badge(PillSize::Lg, p)
            .child(icon(IconName::Clock, p.ink_secondary))
            .child(format_playtime(total_secs));

        let favorite_id = game_id.to_string();
        let favorite = pill_surface("detail-favorite", PillSize::Lg, false, p)
            .child(icon(
                IconName::Heart,
                if game.favorite { p.favorite } else { p.ink },
            ))
            .child(if game.favorite { "已收藏" } else { "收藏" })
            .on_click(cx.listener(move |this, _, _, cx| {
                let id = favorite_id.clone();
                this.library.update(cx, |l, cx| l.toggle_favorite(id, cx));
            }))
            .tap_scale(TAP_SCALE_PILL);

        let status_button = |id: &'static str,
                             status: GameStatus,
                             icon_name: IconName,
                             active_color: Hsla,
                             active_label: &'static str,
                             idle_label: &'static str| {
            let active = game.status == status;
            let game_id = game_id.to_string();
            pill_surface(id, PillSize::Lg, false, p)
                .child(icon(icon_name, if active { active_color } else { p.ink }))
                .child(if active { active_label } else { idle_label })
                .on_click(cx.listener(move |this, _, _, cx| {
                    let game_id = game_id.clone();
                    this.library
                        .update(cx, |l, cx| l.toggle_terminal_status(&game_id, status, cx));
                }))
                .tap_scale(TAP_SCALE_PILL)
        };
        let finished = status_button(
            "detail-finished",
            GameStatus::Finished,
            IconName::CircleCheck,
            p.success,
            "已通关",
            "通关",
        );
        let shelved = status_button(
            "detail-shelved",
            GameStatus::Shelved,
            IconName::Archive,
            p.warning,
            "已搁置",
            "搁置",
        );

        let settings = pill_surface("detail-settings", PillSize::Lg, false, p)
            .child(icon(IconName::SlidersHorizontal, p.ink))
            .child("设置")
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)))
            .tap_scale(TAP_SCALE_PILL);

        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .child(launch)
            .child(playtime)
            .child(favorite)
            .child(finished)
            .child(shelved)
            .child(settings);

        // 底部留出 40px（比原 24px 多 16px）以完整容纳操作胶囊向下延伸的投影，
        // 避免外层 `.overflow_hidden()` 在横幅底边裁切阴影产生横线。
        div()
            .relative()
            .flex()
            .flex_col()
            .justify_end()
            .w_full()
            .min_h(px(height + 16.))
            .pt(px(80.))
            .pb(px(40.))
            .child(
                page_container(viewport_width).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(title)
                        .when(!item.tags.is_empty(), |el| el.child(tags))
                        .child(actions),
                ),
            )
            .into_any_element()
    }
}

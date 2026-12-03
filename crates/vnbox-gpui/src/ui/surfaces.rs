//! 液态玻璃材质与基础 UI 控件。

use std::time::Duration;

use crate::ui::icon::Icon;
use crate::ui::input::{Input, InputState};
use gpui::{
    Animation, AnimationExt as _, App, BoxShadow, ClickEvent, Div, ElementId, Entity, FontWeight,
    Hsla, ImageSource, Interpolate as _, LiquidGlass, ObjectFit, Pixels, RenderImage, SharedString,
    Size, Stateful, Styled, Window, div, img, point, prelude::*, px, radians,
};
use gpui_kit::assets::IconName;

use crate::ui::theme::Palette;

/// Clear Glass 预设：`blur = 0`；关闭色散（`dispersion = 0`）与边缘白色高光（`highlight_intensity = 0`）。
/// 所有 Clear Glass 元素高度均为 42px（半高 21px），折射位移必须小于半高，否则边缘像素会越过中心
/// 采样到对侧元素之外（含投影的暗色区域），在圆形按钮边缘形成杂色，因此与 `PillSize::Lg` 取同一组参数。
fn clear_glass_lens() -> LiquidGlass {
    LiquidGlass::default()
        .refraction_height(px(12.))
        .refraction_amount(px(20.))
        .chromatic_aberration(0.0)
        .vibrancy(1.5)
        .highlight_intensity(0.0)
        .highlight_width(px(0.))
}

/// 胶囊专用的柔和透镜：折射区域随胶囊高度缩放并关闭色散，避免小尺寸元素边缘出现彩色描边。
fn pill_glass_lens(size: PillSize) -> LiquidGlass {
    let (height, amount) = match size {
        PillSize::Sm => (6., 10.),
        PillSize::Md => (9., 15.),
        PillSize::Lg => (12., 20.),
    };
    LiquidGlass::default()
        .refraction_height(px(height))
        .refraction_amount(px(amount))
        .chromatic_aberration(0.0)
        .vibrancy(1.2)
        .highlight_intensity(0.0)
        .highlight_width(px(0.))
}

/// 胶囊玻璃材质（与 [`glass`] 的阴影一致，透镜按尺寸缩放）。
fn pill_glass<E: Styled>(el: E, size: PillSize, p: &Palette) -> E {
    el.liquid_glass(pill_glass_lens(size)).shadow(p.shadow())
}

/// `example` 的 Frosted Glass 预设：`blur = 6px`，`refraction = 36px`，`dispersion = 0.3`。
fn frosted_glass_lens() -> LiquidGlass {
    LiquidGlass::default()
        .refraction_height(px(18.))
        .refraction_amount(px(36.))
        .chromatic_aberration(0.3)
        .vibrancy(1.5)
        .highlight_intensity(0.0)
        .highlight_width(px(0.))
}

/// Clear Glass 按钮材质（工具按钮、按钮组、胶囊按钮）；不叠加 `.border_1()` 以避免玻璃边缘白边。
pub fn glass<E: Styled>(el: E, p: &Palette) -> E {
    el.liquid_glass(clear_glass_lens()).shadow(p.shadow())
}

/// 在 `glass`（`t = 0`）与抬升态（`t = 1`）之间平滑插值材质，消除搜索胶囊展开/收回时的背景跳变。
pub fn glass_morph<E: Styled>(el: E, t: f32, p: &Palette) -> E {
    let t = t.clamp(0.0, 1.0);
    let lerp = |a: f32, b: f32| a + (b - a) * t;
    let shadows: Vec<BoxShadow> = p
        .shadow()
        .into_iter()
        .zip(p.shadow_lg())
        .map(|(a, b)| BoxShadow {
            color: Hsla::interpolate(a.color, b.color, t),
            offset: point(
                px(lerp(a.offset.x.as_f32(), b.offset.x.as_f32())),
                px(lerp(a.offset.y.as_f32(), b.offset.y.as_f32())),
            ),
            blur_radius: px(lerp(a.blur_radius.as_f32(), b.blur_radius.as_f32())),
            spread_radius: px(lerp(a.spread_radius.as_f32(), b.spread_radius.as_f32())),
            inset: a.inset,
        })
        .collect();
    let el = if t > 0.001 {
        el.bg(p.glass_elevated.opacity(p.glass_elevated.a * t))
    } else {
        el
    };
    el.liquid_glass(clear_glass_lens()).shadow(shadows)
}

/// Frosted Glass：轻提示（Toast）。
pub fn glass_popover<E: Styled>(el: E, p: &Palette) -> E {
    el.bg(p.glass_popover)
        .backdrop_blur(px(6.))
        .liquid_glass(frosted_glass_lens())
        .shadow(p.shadow_lg())
}

/// Frosted Glass：筛选浮层（Popover）。
pub fn glass_frosted<E: Styled>(el: E, p: &Palette) -> E {
    el.bg(p.glass_frosted)
        .backdrop_blur(px(6.))
        .liquid_glass(frosted_glass_lens())
        .shadow(p.shadow_lg())
}

/// Frosted Glass：右键菜单、下拉浮层与详情卡片。
pub fn frosted_elevated<E: Styled>(el: E, p: &Palette) -> E {
    el.bg(p.frosted_elevated)
        .backdrop_blur(px(6.))
        .liquid_glass(frosted_glass_lens())
        .shadow(p.shadow_lg())
}

/// Frosted Glass：设置面板与首次引导模态框（Modal）。
pub fn frosted_modal<E: Styled>(el: E, p: &Palette) -> E {
    el.bg(p.frosted_modal)
        .backdrop_blur(px(6.))
        .liquid_glass(frosted_glass_lens())
        .shadow(p.shadow_lg())
}

/// Frosted Glass：确认弹窗（Alert Modal）。
pub fn frosted_alert<E: Styled>(el: E, p: &Palette) -> E {
    el.bg(p.alert_surface)
        .backdrop_blur(px(6.))
        .liquid_glass(frosted_glass_lens())
        .shadow(p.alert_shadow())
}

/// 持续旋转的加载指示图标。
pub fn spinner(id: impl Into<ElementId>, size: f32, color: Hsla) -> impl IntoElement {
    Icon::new(IconName::LoaderCircle)
        .size(px(size))
        .text_color(color)
        .with_animation(
            id,
            Animation::new(Duration::from_millis(900)).repeat(),
            |icon, delta| icon.rotate(radians(delta * std::f32::consts::TAU)),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IconSurface {
    /// `glass-surface h-10.5 w-10.5`
    Glass,
    /// 按钮组内的透明按钮 `h-8.5 w-9`
    Group,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IconTone {
    Default,
    Active,
    Danger,
}

/// `GlassIconButton`
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    icon_size: f32,
    surface: IconSurface,
    tone: IconTone,
    p: &Palette,
) -> Stateful<Div> {
    let hover_bg = if surface == IconSurface::Group {
        p.group_hover
    } else {
        p.glass_hover
    };
    let (danger_bg, danger_ink) = (p.danger_subtle, p.danger_ink);
    let base = div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .occlude()
        .text_color(if tone == IconTone::Active {
            p.accent_ink
        } else {
            p.ink
        })
        .map(|el| match tone {
            IconTone::Danger => el.hover(move |s| s.bg(danger_bg).text_color(danger_ink)),
            _ => el.hover(move |s| s.bg(hover_bg)),
        })
        .child(Icon::new(icon).size(px(icon_size)));
    match surface {
        IconSurface::Glass => glass(base.size(px(42.)), p),
        IconSurface::Group => base.h(px(34.)).w(px(36.)),
    }
}

/// `GlassButtonGroup`
pub fn button_group(p: &Palette) -> Div {
    glass(
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .rounded_full()
            .p_1()
            .occlude(),
        p,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PillSize {
    Sm,
    Md,
    Lg,
}

fn pill_sized(el: Div, size: PillSize) -> Div {
    match size {
        PillSize::Sm => el.px_3().py_1().text_size(px(12.)).gap_1(),
        PillSize::Md => el.px_4().py(px(6.)).text_size(px(13.)).gap(px(6.)),
        PillSize::Lg => el.h(px(42.)).px_4().text_size(px(13.5)).gap(px(6.)),
    }
}

/// `GlassPillButton` 容器：玻璃胶囊 + 悬停高亮，内容（图标 / 文字）由调用方追加。
pub fn pill_surface(
    id: impl Into<ElementId>,
    size: PillSize,
    muted: bool,
    p: &Palette,
) -> Stateful<Div> {
    let (hover_bg, ink) = (p.glass_hover, p.ink);
    let el = pill_sized(div().flex().items_center(), size)
        .id(id)
        .rounded_full()
        .cursor_pointer()
        .occlude()
        .font_weight(FontWeight::MEDIUM)
        .text_color(if muted { p.ink_secondary } else { p.ink })
        .hover(move |s| {
            let s = s.bg(hover_bg);
            if muted { s.text_color(ink) } else { s }
        });
    pill_glass(el, size, p)
}

/// `GlassPillButton`
pub fn pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    size: PillSize,
    muted: bool,
    p: &Palette,
) -> Stateful<Div> {
    pill_surface(id, size, muted, p).child(label.into())
}

/// 玻璃胶囊徽章（详情页横幅标签与游玩时长胶囊）：与 [`pill_surface`] 同款 Clear Glass 材质。
pub fn pill_badge(size: PillSize, p: &Palette) -> Div {
    pill_glass(
        pill_sized(div().flex().items_center(), size)
            .rounded_full()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.ink),
        size,
        p,
    )
}

/// `FilterChip`
pub fn filter_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    p: &Palette,
) -> Stateful<Div> {
    let (hover_bg, ink) = (p.recessed_hover, p.ink);
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_1()
        .rounded_full()
        .border_1()
        .px(px(10.))
        .py_1()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .map(|el| {
            if selected {
                el.border_color(p.accent)
                    .bg(p.accent)
                    .text_color(gpui::white())
                    .child(Icon::new(IconName::Check).size(px(12.)))
            } else {
                el.border_color(p.glass_border_subtle)
                    .bg(p.recessed)
                    .text_color(p.ink_secondary)
                    .hover(move |s| s.bg(hover_bg).text_color(ink))
            }
        })
        .child(label.into())
}

/// `EmptyState`
pub fn empty_state(message: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .pt(px(96.))
        .pb_3()
        .text_center()
        .text_size(px(15.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.ink_secondary)
        .child(message.into())
}

/// `EmptyState compact`
pub fn empty_state_compact(message: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .px_5()
        .py_6()
        .text_center()
        .text_size(px(13.))
        .text_color(p.ink_tertiary)
        .child(message.into())
}

/// `OrbPlaceholder size="md"`：缺省封面的两团主题色柔光光斑 + 居中内容。
pub fn orb_placeholder(p: &Palette) -> Div {
    let orb = |color| {
        div()
            .absolute()
            .size(px(96.))
            .rounded_full()
            .bg(color)
            .blur(px(24.))
    };
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .overflow_hidden()
        .bg(p.canvas)
        .child(orb(p.orbs[0]).top(px(-32.)).left(px(-32.)))
        .child(orb(p.orbs[1]).right(px(-32.)).bottom(px(-32.)))
}

/// 全局页面底层背景：优先同步绘制预解码自定义壁纸，未设置时绘制三团柔光流光背景。
pub fn app_canvas_background(
    id: &'static str,
    custom_image: Option<std::sync::Arc<RenderImage>>,
    p: &Palette,
    viewport: Size<Pixels>,
) -> Div {
    let layer = div().absolute().inset_0().overflow_hidden();
    match custom_image {
        Some(image) => layer.child(
            img(ImageSource::Render(image))
                .id(id)
                .size_full()
                .object_fit(ObjectFit::Cover),
        ),
        None => {
            let (w, h) = (viewport.width.as_f32(), viewport.height.as_f32());
            let orb = |color, x: f32, y: f32, radius: f32| {
                let r = radius * 0.7;
                div()
                    .absolute()
                    .left(px(x - r))
                    .top(px(y - r))
                    .size(px(r * 2.))
                    .rounded_full()
                    .bg(color)
                    .blur(px(radius * 0.45))
            };
            layer.child(
                div()
                    .absolute()
                    .inset_0()
                    .overflow_hidden()
                    .child(orb(p.orbs[0], w * 0.10, h * 0.10, 340.))
                    .child(orb(p.orbs[1], w * 0.92, h * 0.32, 320.))
                    .child(orb(p.orbs[2], w * 0.44, h * 0.94, 350.)),
            )
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DialogTone {
    Secondary,
    Primary,
    Danger,
}

/// `DialogButton size="lg"`
pub fn dialog_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: DialogTone,
    disabled: bool,
    p: &Palette,
) -> Stateful<Div> {
    let (bg, fg, hover_bg) = match tone {
        DialogTone::Secondary => (p.dialog_secondary, p.ink, p.dialog_secondary_hover),
        DialogTone::Primary => (p.apple_blue, gpui::white(), p.apple_blue.opacity(0.9)),
        DialogTone::Danger => (p.apple_red, gpui::white(), p.apple_red.opacity(0.9)),
    };
    div()
        .id(id)
        .flex()
        .flex_1()
        .h(px(44.))
        .px_4()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_size(px(15.))
        .font_weight(FontWeight::MEDIUM)
        .bg(bg)
        .text_color(fg)
        .map(|el| {
            if disabled {
                el.opacity(0.5).cursor_not_allowed()
            } else {
                el.cursor_pointer().hover(move |s| s.bg(hover_bg))
            }
        })
        .child(label.into())
}

/// 输入框右侧的圆形清除按钮。
pub fn clear_button(
    id: impl Into<ElementId>,
    size: f32,
    icon_size: f32,
    color: Hsla,
    p: &Palette,
) -> Stateful<Div> {
    let (hover_bg, ink) = (p.recessed_hover, p.ink);
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .size(px(size))
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .text_color(color)
        .hover(move |s| s.bg(hover_bg).text_color(ink))
        .child(Icon::new(IconName::X).size(px(icon_size)))
}

/// 凹陷搜索框（筛选浮层、着色器选择器）：放大镜 + 无框输入框 + 有内容时的清除按钮。
pub fn recessed_search_field(
    input: &Entity<InputState>,
    clear_id: &'static str,
    show_clear: bool,
    on_clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    p: &Palette,
) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .rounded(px(12.))
        .border_1()
        .border_color(p.glass_border_subtle)
        .bg(p.recessed)
        .px(px(10.))
        .py(px(6.))
        .child(
            Icon::new(IconName::Search)
                .size(px(14.))
                .text_color(p.ink_tertiary),
        )
        .child(
            div().flex_1().min_w_0().child(
                Input::new(input)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .h(px(20.))
                    .px_0()
                    .py_0()
                    .text_size(px(13.))
                    .text_color(p.ink),
            ),
        )
        .when(show_clear, |el| {
            el.child(clear_button(clear_id, 18., 12., p.ink_tertiary, p).on_click(on_clear))
        })
}

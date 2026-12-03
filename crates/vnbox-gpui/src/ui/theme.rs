use gpui::{App, BoxShadow, Global, Hsla, Rgba, px};

/// 浅色 / 深色全局页面底色 RGB（与 `Palette::canvas` 同源，供横幅像素级过渡直接混合）。
pub const LIGHT_CANVAS_RGB: [u8; 3] = [0xf2, 0xf4, 0xf8];
pub const DARK_CANVAS_RGB: [u8; 3] = [0x0d, 0x10, 0x17];

/// `rgba(r, g, b, a)`，与 `src/styles/tokens.css` 中的写法一一对应。
const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba {
        r: r as f32 / 255.,
        g: g as f32 / 255.,
        b: b as f32 / 255.,
        a,
    }
}

fn c(color: Rgba) -> Hsla {
    color.into()
}

/// 全局设计令牌调色板，按窗口亮暗外观切换。
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub canvas: Hsla,
    pub orbs: [Hsla; 3],

    pub ink: Hsla,
    pub ink_secondary: Hsla,
    pub ink_tertiary: Hsla,

    pub glass_elevated: Hsla,
    pub glass_popover: Hsla,
    pub glass_frosted: Hsla,
    pub glass_hover: Hsla,
    pub glass_border_subtle: Hsla,

    pub frosted_elevated: Hsla,
    pub frosted_modal: Hsla,
    pub alert_surface: Hsla,
    pub scrim: Hsla,

    pub settings_card_bg: Hsla,
    pub settings_card_border: Hsla,
    pub toggle_track: Hsla,
    pub toggle_accent: Hsla,
    pub slider_accent: Hsla,

    pub recessed: Hsla,
    pub recessed_hover: Hsla,
    pub group_hover: Hsla,
    pub segment_track: Hsla,
    pub segment_active: Hsla,
    pub settings_divider: Hsla,
    /// 右键菜单项悬停底色（`bg-black/[0.055]` / `dark:bg-white/[0.09]`）
    pub menu_hover: Hsla,
    /// 弹窗次要按钮（`bg-black/[0.09]` / `dark:bg-white/[0.14]`）
    pub dialog_secondary: Hsla,
    pub dialog_secondary_hover: Hsla,
    /// 删除弹窗中的路径代码块底色
    pub code_surface: Hsla,

    pub accent: Hsla,
    pub accent_ink: Hsla,
    pub accent_subtle: Hsla,
    pub apple_blue: Hsla,
    pub apple_red: Hsla,
    pub danger_ink: Hsla,
    pub danger_subtle: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub favorite: Hsla,

    shadow_color: [Hsla; 2],
    shadow_lg_color: [Hsla; 2],
    alert_shadow_color: [Hsla; 2],
}

impl Global for Palette {}

impl Palette {
    pub fn light() -> Self {
        Self {
            dark: false,
            canvas: c(rgba(
                LIGHT_CANVAS_RGB[0],
                LIGHT_CANVAS_RGB[1],
                LIGHT_CANVAS_RGB[2],
                1.,
            )),
            orbs: [
                c(rgba(120, 178, 255, 0.34)),
                c(rgba(196, 154, 255, 0.28)),
                c(rgba(125, 224, 200, 0.26)),
            ],
            ink: c(rgba(15, 23, 42, 0.92)),
            ink_secondary: c(rgba(15, 23, 42, 0.62)),
            ink_tertiary: c(rgba(15, 23, 42, 0.42)),
            glass_elevated: c(rgba(250, 251, 254, 0.24)),
            glass_popover: c(rgba(255, 255, 255, 0.38)),
            glass_frosted: c(rgba(248, 249, 253, 0.56)),
            glass_hover: c(rgba(255, 255, 255, 0.18)),
            glass_border_subtle: c(rgba(15, 23, 42, 0.08)),
            frosted_elevated: c(rgba(252, 253, 255, 0.62)),
            frosted_modal: c(rgba(242, 242, 247, 0.68)),
            alert_surface: c(rgba(246, 246, 248, 0.72)),
            scrim: c(rgba(15, 23, 42, 0.22)),
            settings_card_bg: c(rgba(255, 255, 255, 0.90)),
            settings_card_border: c(rgba(15, 23, 42, 0.05)),
            toggle_track: c(rgba(120, 120, 120, 0.20)),
            toggle_accent: c(rgba(0x34, 0xc7, 0x59, 1.)),
            slider_accent: c(rgba(0x00, 0x88, 0xff, 1.)),
            recessed: c(rgba(15, 23, 42, 0.04)),
            recessed_hover: c(rgba(15, 23, 42, 0.08)),
            group_hover: c(rgba(255, 255, 255, 0.42)),
            segment_track: c(rgba(15, 23, 42, 0.07)),
            segment_active: c(rgba(255, 255, 255, 0.92)),
            settings_divider: c(rgba(60, 60, 67, 0.11)),
            menu_hover: c(rgba(0, 0, 0, 0.055)),
            dialog_secondary: c(rgba(0, 0, 0, 0.09)),
            dialog_secondary_hover: c(rgba(0, 0, 0, 0.14)),
            code_surface: c(rgba(0, 0, 0, 0.045)),
            accent: c(rgba(0x3b, 0x82, 0xf6, 1.)),
            accent_ink: c(rgba(0x25, 0x63, 0xeb, 1.)),
            accent_subtle: c(rgba(59, 130, 246, 0.14)),
            apple_blue: c(rgba(0x00, 0x7a, 0xff, 1.)),
            apple_red: c(rgba(0xff, 0x3b, 0x30, 1.)),
            danger_ink: c(rgba(0xef, 0x44, 0x44, 1.)),
            danger_subtle: c(rgba(239, 68, 68, 0.16)),
            success: c(rgba(0x05, 0x96, 0x69, 1.)),
            warning: c(rgba(0xd9, 0x77, 0x06, 1.)),
            favorite: c(rgba(0xf4, 0x3f, 0x5e, 1.)),
            shadow_color: [c(rgba(15, 23, 42, 0.08)), c(rgba(15, 23, 42, 0.05))],
            shadow_lg_color: [c(rgba(15, 23, 42, 0.15)), c(rgba(15, 23, 42, 0.06))],
            alert_shadow_color: [c(rgba(15, 23, 42, 0.16)), c(rgba(15, 23, 42, 0.06))],
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            canvas: c(rgba(
                DARK_CANVAS_RGB[0],
                DARK_CANVAS_RGB[1],
                DARK_CANVAS_RGB[2],
                1.,
            )),
            orbs: [
                c(rgba(56, 139, 253, 0.24)),
                c(rgba(163, 113, 247, 0.22)),
                c(rgba(45, 212, 191, 0.18)),
            ],
            ink: c(rgba(248, 250, 252, 0.95)),
            ink_secondary: c(rgba(226, 232, 240, 0.68)),
            ink_tertiary: c(rgba(203, 213, 225, 0.45)),
            glass_elevated: c(rgba(24, 29, 40, 0.30)),
            glass_popover: c(rgba(22, 26, 36, 0.42)),
            glass_frosted: c(rgba(24, 27, 36, 0.54)),
            glass_hover: c(rgba(255, 255, 255, 0.1)),
            glass_border_subtle: c(rgba(255, 255, 255, 0.08)),
            frosted_elevated: c(rgba(28, 32, 44, 0.60)),
            frosted_modal: c(rgba(22, 22, 27, 0.66)),
            alert_surface: c(rgba(34, 34, 40, 0.70)),
            scrim: c(rgba(2, 6, 14, 0.5)),
            settings_card_bg: c(rgba(44, 44, 50, 0.80)),
            settings_card_border: c(rgba(255, 255, 255, 0.07)),
            toggle_track: c(rgba(120, 120, 128, 0.36)),
            toggle_accent: c(rgba(0x30, 0xd1, 0x58, 1.)),
            slider_accent: c(rgba(0x00, 0x91, 0xff, 1.)),
            recessed: c(rgba(255, 255, 255, 0.06)),
            recessed_hover: c(rgba(255, 255, 255, 0.12)),
            group_hover: c(rgba(255, 255, 255, 0.1)),
            segment_track: c(rgba(0, 0, 0, 0.28)),
            segment_active: c(rgba(255, 255, 255, 0.18)),
            settings_divider: c(rgba(255, 255, 255, 0.09)),
            menu_hover: c(rgba(255, 255, 255, 0.09)),
            dialog_secondary: c(rgba(255, 255, 255, 0.14)),
            dialog_secondary_hover: c(rgba(255, 255, 255, 0.2)),
            code_surface: c(rgba(255, 255, 255, 0.07)),
            accent: c(rgba(0x3b, 0x82, 0xf6, 1.)),
            accent_ink: c(rgba(0x60, 0xa5, 0xfa, 1.)),
            accent_subtle: c(rgba(96, 165, 250, 0.2)),
            apple_blue: c(rgba(0x0a, 0x84, 0xff, 1.)),
            apple_red: c(rgba(0xff, 0x45, 0x3a, 1.)),
            danger_ink: c(rgba(0xf8, 0x71, 0x71, 1.)),
            danger_subtle: c(rgba(239, 68, 68, 0.24)),
            success: c(rgba(0x34, 0xd3, 0x99, 1.)),
            warning: c(rgba(0xfb, 0xbf, 0x24, 1.)),
            favorite: c(rgba(0xfb, 0x71, 0x85, 1.)),
            shadow_color: [c(rgba(0, 0, 0, 0.34)), c(rgba(0, 0, 0, 0.2))],
            shadow_lg_color: [c(rgba(0, 0, 0, 0.52)), c(rgba(0, 0, 0, 0.28))],
            alert_shadow_color: [c(rgba(0, 0, 0, 0.56)), c(rgba(0, 0, 0, 0.3))],
        }
    }

    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_else(Self::light)
    }

    /// `--glass-shadow`
    pub fn shadow(&self) -> Vec<BoxShadow> {
        let [a, b] = self.shadow_color;
        let (y, blur) = if self.dark { (8., 28.) } else { (6., 24.) };
        vec![
            BoxShadow::new(px(0.), px(y), a).blur_radius(px(blur)),
            BoxShadow::new(px(0.), px(1.), b).blur_radius(px(3.)),
        ]
    }

    /// `--glass-shadow-lg`
    pub fn shadow_lg(&self) -> Vec<BoxShadow> {
        let [a, b] = self.shadow_lg_color;
        let (y1, blur1, y2, blur2) = if self.dark {
            (24., 56., 4., 12.)
        } else {
            (20., 48., 2., 8.)
        };
        vec![
            BoxShadow::new(px(0.), px(y1), a).blur_radius(px(blur1)),
            BoxShadow::new(px(0.), px(y2), b).blur_radius(px(blur2)),
        ]
    }

    /// `--frosted-alert-shadow`
    pub fn alert_shadow(&self) -> Vec<BoxShadow> {
        let [a, b] = self.alert_shadow_color;
        let (y, blur) = if self.dark { (28., 68.) } else { (24., 60.) };
        vec![
            BoxShadow::new(px(0.), px(y), a).blur_radius(px(blur)),
            BoxShadow::new(px(0.), px(4.), b).blur_radius(px(16.)),
        ]
    }
}

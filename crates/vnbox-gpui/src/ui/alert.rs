//! 确认弹窗外壳：标题 + 说明 + 可选提示块 + 底部按钮行。

use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, MouseButton, MouseDownEvent, SharedString, Window,
    div, prelude::*, px, relative,
};

use crate::ui::overlay::{modal_layer, pop_in, stop_mouse};
use crate::ui::surfaces::frosted_alert;
use crate::ui::theme::Palette;

/// 弹窗正文下方的圆角提示块（路径 / 错误信息）。
pub fn note_block(p: &Palette) -> Div {
    div()
        .mt_3()
        .rounded(px(16.))
        .px_3()
        .py_2()
        .text_size(px(12.5))
        .line_height(relative(1.375))
        .text_color(p.ink_secondary)
}

pub struct AlertDialog {
    /// 元素 ID 前缀（需在窗口内唯一）。
    pub id: &'static str,
    pub open: bool,
    pub priority: usize,
    pub title: SharedString,
    pub description: SharedString,
    /// 说明下方的附加内容（如 [`note_block`]）。
    pub extra: Vec<AnyElement>,
    pub buttons: Vec<AnyElement>,
}

impl AlertDialog {
    pub fn render(
        self,
        p: &Palette,
        on_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        self.render_with_width(336., p, on_dismiss)
    }

    /// 以指定面板宽度渲染（用于内容较多的选择类弹窗）。
    pub fn render_with_width(
        self,
        width: f32,
        p: &Palette,
        on_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let panel = frosted_alert(
            div()
                .id(ElementId::Name(format!("{}-panel", self.id).into()))
                .occlude()
                .w(px(width))
                .px_6()
                .pt_6()
                .pb_5()
                .rounded(px(32.))
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, stop_mouse),
            p,
        )
        .child(
            div()
                .text_size(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(relative(1.32))
                .letter_spacing(-0.018)
                .text_color(p.ink)
                .child(self.title),
        )
        .child(
            div()
                .mt(px(10.))
                .text_size(px(14.))
                .line_height(relative(1.48))
                .text_color(p.ink_secondary)
                .child(self.description),
        )
        .children(self.extra)
        .child(div().mt(px(22.)).flex().gap_3().children(self.buttons));

        let (open, spring_id) = (self.open, format!("{}-spring", self.id));
        modal_layer(self.id, open, self.priority, p, on_dismiss, move |layer| {
            layer.p_4().child(pop_in(panel, spring_id, open, 0.94, 8.))
        })
    }
}

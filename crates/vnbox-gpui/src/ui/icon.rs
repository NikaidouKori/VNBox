//! 轻量级 SVG 图标元素封装（替代 `gpui-component::Icon`）。

use gpui::{
    AnyElement, App, Hsla, IntoElement, Radians, RenderOnce, SharedString, StyleRefinement, Styled,
    Transformation, Window, prelude::FluentBuilder as _, svg,
};
use gpui_kit::assets::IconNamed;

#[derive(Clone, IntoElement)]
pub struct Icon {
    style: StyleRefinement,
    path: SharedString,
    text_color: Option<Hsla>,
    transformation: Option<Transformation>,
}

impl<T: IconNamed> From<T> for Icon {
    fn from(value: T) -> Self {
        Self {
            style: StyleRefinement::default(),
            path: value.path(),
            text_color: None,
            transformation: None,
        }
    }
}

impl Icon {
    pub fn new(icon: impl Into<Self>) -> Self {
        icon.into()
    }

    pub fn rotate(mut self, radians: impl Into<Radians>) -> Self {
        self.transformation = Some(Transformation::rotate(radians));
        self
    }
}

impl Styled for Icon {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }

    fn text_color(mut self, color: impl Into<Hsla>) -> Self {
        self.text_color = Some(color.into());
        self
    }
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let text_size = window.text_style().font_size.to_pixels(window.rem_size());
        let text_color = self.text_color.unwrap_or(window.text_style().color);
        let has_base_size = self.style.size.width.is_some() || self.style.size.height.is_some();

        svg()
            .map(|mut this| {
                *this.style() = self.style;
                this
            })
            .flex_shrink_0()
            .text_color(text_color)
            .when(!has_base_size, |this| this.size(text_size))
            .path(self.path)
            .when_some(self.transformation, |this, t| this.with_transformation(t))
    }
}

impl From<Icon> for AnyElement {
    fn from(val: Icon) -> Self {
        val.into_any_element()
    }
}

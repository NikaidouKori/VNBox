//! 列表行内可点击编辑的备注：悬停显示铅笔按钮，回车或失焦保存，Esc 取消。

use std::rc::Rc;

use crate::ui::icon::Icon;
use crate::ui::input::{Input, InputEvent, InputState};
use gpui::{
    AppContext as _, ClickEvent, Context, ElementId, Entity, IntoElement, RenderOnce, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use gpui_kit::assets::IconName;

use crate::ui::theme::Palette;

type EditHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App)>;
type CommitHandler<V> = fn(&mut V, SharedString, String, &mut Context<V>);

/// 同一时刻只会编辑一条备注：所有行共享一个输入框，状态里记录当前编辑的目标行。
pub struct NoteEditState {
    pub input: Entity<InputState>,
    target: Option<SharedString>,
    _subscription: Subscription,
}

impl NoteEditState {
    /// `accessor` 取出视图中的本状态；`on_commit(view, target, note, cx)` 在回车 / 失焦时调用。
    pub fn new<V: 'static>(
        placeholder: &'static str,
        accessor: fn(&mut V) -> &mut Self,
        on_commit: CommitHandler<V>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                return;
            }
            let note = input.read(cx).value().trim().to_string();
            if let Some(target) = accessor(this).target.take() {
                on_commit(this, target, note, cx);
                cx.notify();
            }
        });
        Self {
            input,
            target: None,
            _subscription: subscription,
        }
    }

    /// 开始编辑 `target` 行并聚焦输入框。
    pub fn begin<V: 'static>(
        &mut self,
        target: impl Into<SharedString>,
        note: &str,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        self.target = Some(target.into());
        let note = note.to_string();
        self.input.update(cx, |input, cx| {
            input.set_value(note, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// 放弃当前编辑；返回此前是否处于编辑状态。
    pub fn cancel<V: 'static>(&mut self, cx: &mut Context<V>) -> bool {
        let was_editing = self.target.take().is_some();
        if was_editing {
            cx.notify();
        }
        was_editing
    }

    /// 若 `target` 行正在编辑，返回共享输入框。
    pub fn input_for(&self, target: &str) -> Option<Entity<InputState>> {
        (self.target.as_deref() == Some(target)).then(|| self.input.clone())
    }
}

#[derive(IntoElement)]
pub struct InlineNoteEditor {
    id: ElementId,
    group: SharedString,
    note: SharedString,
    editing: Option<Entity<InputState>>,
    on_edit: EditHandler,
}

impl InlineNoteEditor {
    /// `group` 为所在行 `.group(..)` 的名称，用于悬停时显示铅笔按钮。
    pub fn new(
        id: impl Into<ElementId>,
        group: impl Into<SharedString>,
        note: impl Into<SharedString>,
        editing: Option<Entity<InputState>>,
        on_edit: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            group: group.into(),
            note: note.into(),
            editing,
            on_edit: Rc::new(on_edit),
        }
    }
}

impl RenderOnce for InlineNoteEditor {
    fn render(self, _window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let p = Palette::get(cx);
        let row = div().flex().min_w_0().items_center().gap(px(6.));
        match self.editing {
            Some(input) => row.child(
                div()
                    .min_w_0()
                    .flex_1()
                    .rounded(px(6.))
                    .bg(p.recessed)
                    .px_2()
                    .child(
                        Input::new(&input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .h(px(22.))
                            .px_0()
                            .py_0()
                            .text_size(px(12.))
                            .text_color(p.ink),
                    ),
            ),
            None => {
                let (ink, on_edit) = (p.ink, self.on_edit);
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(p.ink_secondary)
                        .child(if self.note.is_empty() {
                            SharedString::from("无备注")
                        } else {
                            self.note
                        }),
                )
                .child(
                    div()
                        .id(self.id)
                        .flex()
                        .flex_shrink_0()
                        .size(px(18.))
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(p.ink_tertiary)
                        .opacity(0.)
                        .group_hover(self.group, |s| s.opacity(1.))
                        .hover(move |s| s.text_color(ink))
                        .on_click(move |event, window, cx| on_edit(event, window, cx))
                        .child(Icon::new(IconName::Pencil).size(px(12.))),
                )
            }
        }
    }
}

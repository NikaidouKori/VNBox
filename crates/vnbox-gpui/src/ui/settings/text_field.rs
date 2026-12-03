use crate::ui::input::{InputEvent, InputState, TextareaState};
use gpui::{Context, EventEmitter, SharedString, Window};

/// `InputState` 与 `TextareaState` 的公共文本接口。
pub trait TextField: EventEmitter<InputEvent> + Sized + 'static {
    fn create(window: &mut Window, cx: &mut Context<Self>) -> Self;
    fn text(&self) -> SharedString;
    fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>);
}

impl TextField for InputState {
    fn create(window: &mut Window, cx: &mut Context<Self>) -> Self {
        InputState::new(window, cx)
    }

    fn text(&self) -> SharedString {
        self.value()
    }

    fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.set_value(text, window, cx);
    }
}

impl TextField for TextareaState {
    fn create(window: &mut Window, cx: &mut Context<Self>) -> Self {
        TextareaState::new(window, cx)
    }

    fn text(&self) -> SharedString {
        self.value()
    }

    fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.set_value(text, window, cx);
    }
}

//! 与 [`SettingsState`] 字段双向绑定的文本输入框：输入即写回 Store；Store 被整体覆盖（加载 / 恢复备份）时回填输入框。

use crate::ui::input::InputEvent;
use gpui::{AppContext as _, Context, Entity, Subscription, Window};

use crate::state::settings::{SettingsEvent, SettingsState};
use crate::ui::settings::TextField;

pub type ReadField = fn(&SettingsState) -> &str;
pub type WriteField = fn(&mut SettingsState, String, &mut Context<SettingsState>);

pub struct BoundInput<F: TextField> {
    pub field: Entity<F>,
    _subscriptions: [Subscription; 2],
}

impl<F: TextField> BoundInput<F> {
    pub fn new<V: 'static>(
        settings: &Entity<SettingsState>,
        configure: impl FnOnce(F) -> F,
        read: ReadField,
        write: WriteField,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let initial = read(settings.read(cx)).to_string();
        let field = cx.new(|cx| {
            let mut field = configure(F::create(window, cx));
            field.set_text(initial, window, cx);
            field
        });

        let store = settings.clone();
        let on_input = cx.subscribe(&field, move |_, field, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let value = field.read(cx).text().to_string();
            store.update(cx, |s, cx| {
                if read(s) != value {
                    write(s, value, cx);
                }
            });
        });

        let target_field = field.clone();
        let on_reload = cx.subscribe_in(
            settings,
            window,
            move |_, settings, event: &SettingsEvent, window, cx| {
                if !event.is_reload() {
                    return;
                }
                let target = read(settings.read(cx)).to_string();
                target_field.update(cx, |f, cx| {
                    if f.text().as_ref() != target.as_str() {
                        f.set_text(target, window, cx);
                    }
                });
            },
        );

        Self {
            field,
            _subscriptions: [on_input, on_reload],
        }
    }
}

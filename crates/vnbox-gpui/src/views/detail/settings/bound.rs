//! 与 [`GameConfigState`] 字段双向绑定的文本输入框：输入即写回 Store；Store 的值与输入框不一致时（加载 / 外部修改）回填。

use crate::ui::input::InputEvent;
use gpui::{AppContext as _, Context, Entity, Subscription, Window};

use crate::state::game_config::GameConfigState;
use crate::ui::settings::TextField;

pub type ReadField = fn(&GameConfigState) -> &str;
pub type WriteField = fn(&mut GameConfigState, String, &mut Context<GameConfigState>);

pub struct BoundField<F: TextField> {
    pub field: Entity<F>,
    _subscriptions: [Subscription; 2],
}

impl<F: TextField> BoundField<F> {
    pub fn new<V: 'static>(
        config: &Entity<GameConfigState>,
        configure: impl FnOnce(F) -> F,
        read: ReadField,
        write: WriteField,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let initial = read(config.read(cx)).to_string();
        let field = cx.new(|cx| {
            let mut field = configure(F::create(window, cx));
            field.set_text(initial, window, cx);
            field
        });

        let store = config.clone();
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
        let on_store = cx.subscribe_in(config, window, move |_, config, _, window, cx| {
            let target = read(config.read(cx)).to_string();
            target_field.update(cx, |f, cx| {
                if f.text().as_ref() != target.as_str() {
                    f.set_text(target, window, cx);
                }
            });
        });

        Self {
            field,
            _subscriptions: [on_input, on_store],
        }
    }
}

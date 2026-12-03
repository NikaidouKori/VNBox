//! 「游戏信息管理」页：在线刮削与手动编辑。

mod manual;
mod scrape;

use gpui::{Context, Entity, IntoElement, Render, Window, div, prelude::*, px};

use self::manual::ManualPanel;
use self::scrape::ScrapePanel;
use crate::state::library::LibraryState;
use crate::state::settings::SettingsState;
use crate::ui::settings::SegmentedControl;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Scrape,
    Manual,
}

pub struct MetadataSection {
    mode: Mode,
    scrape: Entity<ScrapePanel>,
    manual: Entity<ManualPanel>,
}

impl MetadataSection {
    pub fn new(
        game_id: String,
        library: Entity<LibraryState>,
        settings: Entity<SettingsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            mode: Mode::Scrape,
            scrape: cx
                .new(|cx| ScrapePanel::new(game_id.clone(), library.clone(), settings, window, cx)),
            manual: cx.new(|cx| ManualPanel::new(game_id, library, window, cx)),
        }
    }
}

impl Render for MetadataSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = match self.mode {
            Mode::Scrape => self.scrape.clone().into_any_element(),
            Mode::Manual => self.manual.clone().into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                SegmentedControl::new(
                    "metadata-mode",
                    ["在线搜索", "手动编辑"],
                    usize::from(self.mode == Mode::Manual),
                )
                .on_change(cx.listener(|this, &ix: &usize, _, cx| {
                    this.mode = if ix == 0 { Mode::Scrape } else { Mode::Manual };
                    cx.notify();
                })),
            )
            .child(panel)
    }
}

use crate::ui::input::{InputEvent, InputState};
use gpui::{Context, Entity, Render, Subscription, Window, div, prelude::*, px};
use vnbox_core::data_files::ManagedDatabase;
use vnbox_core::scraper::{KeyCheck, KeyProvider, verify_key};

use super::bound_input::{BoundInput, ReadField, WriteField};
use crate::gpui_tokio::Tokio;
use crate::state::data_files::DataFilesState;
use crate::state::settings::SettingsState;
use crate::ui::settings::{Feedback, SettingsActionRow, SettingsGroup, inline_input, settings_row};
use crate::ui::theme::Palette;

const PROVIDERS: [KeyProvider; 2] = [KeyProvider::Bangumi, KeyProvider::SteamGridDb];

/// 访问密钥在设置中的读写绑定。
fn key_binding(provider: KeyProvider) -> (ReadField, WriteField) {
    match provider {
        KeyProvider::Bangumi => (
            |s| &s.settings.scrapers.bangumi_api_key,
            |s, v, cx| s.update_scrapers(|sc| sc.bangumi_api_key = v, cx),
        ),
        KeyProvider::SteamGridDb => (
            |s| &s.settings.scrapers.steamgriddb_api_key,
            |s, v, cx| s.update_scrapers(|sc| sc.steamgriddb_api_key = v, cx),
        ),
    }
}

fn footer(provider: KeyProvider) -> &'static str {
    match provider {
        KeyProvider::Bangumi => "用于获取更多游戏资料并提升稳定性，密钥仅保存在本机。",
        KeyProvider::SteamGridDb => "用于补充获取游戏高清横幅图。",
    }
}

fn check_feedback(provider: KeyProvider, check: KeyCheck) -> Feedback {
    match check {
        KeyCheck::Valid(Some(name)) => Feedback::success(format!("验证通过（{name}）。")),
        KeyCheck::Valid(None) => Feedback::success("验证通过。"),
        KeyCheck::Rejected => {
            Feedback::error(format!("访问密钥无效，请核对 {} 密钥。", provider.name()))
        }
        KeyCheck::Unavailable(msg) => Feedback::warning(msg),
    }
}

/// 单个刮削服务的访问密钥输入与校验状态。
struct KeySlot {
    provider: KeyProvider,
    input: BoundInput<InputState>,
    verifying: bool,
    feedback: Option<Feedback>,
}

pub struct ScraperSection {
    settings: Entity<SettingsState>,
    data_files: Entity<DataFilesState>,
    slots: [KeySlot; 2],
    _subscriptions: Vec<Subscription>,
}

impl ScraperSection {
    pub fn new(
        settings: Entity<SettingsState>,
        data_files: Entity<DataFilesState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let slots = PROVIDERS.map(|provider| {
            let (read, write) = key_binding(provider);
            let placeholder = format!("输入 {} 访问密钥", provider.name());
            KeySlot {
                provider,
                input: BoundInput::new(
                    &settings,
                    |s: InputState| s.masked(true).placeholder(placeholder),
                    read,
                    write,
                    window,
                    cx,
                ),
                verifying: false,
                feedback: None,
            }
        });
        let mut subscriptions: Vec<Subscription> = slots
            .iter()
            .enumerate()
            .map(|(ix, slot)| {
                cx.subscribe(&slot.input.field, move |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change)
                        && this.slots[ix].feedback.take().is_some()
                    {
                        cx.notify();
                    }
                })
            })
            .collect();
        subscriptions.push(cx.observe(&data_files, |_, _, cx| cx.notify()));
        Self {
            settings,
            data_files,
            slots,
            _subscriptions: subscriptions,
        }
    }

    fn verify(&mut self, ix: usize, cx: &mut Context<Self>) {
        let slot = &mut self.slots[ix];
        if slot.verifying {
            return;
        }
        let state = self.settings.read(cx);
        let token = key_binding(slot.provider).0(state).trim().to_string();
        let proxy =
            Some(state.settings.scrapers.proxy_url.trim().to_string()).filter(|p| !p.is_empty());
        if token.is_empty() {
            slot.feedback = Some(Feedback::error(format!(
                "请先填写 {} 访问密钥。",
                slot.provider.name()
            )));
            cx.notify();
            return;
        }

        slot.verifying = true;
        slot.feedback = None;
        cx.notify();

        let provider = slot.provider;
        let req = Tokio::spawn(cx, async move {
            verify_key(provider, &token, proxy.as_deref()).await
        });
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                let slot = &mut this.slots[ix];
                slot.verifying = false;
                slot.feedback = Some(
                    result.map_or_else(Feedback::error, |check| check_feedback(provider, check)),
                );
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ScraperSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let groups = self.slots.iter().enumerate().map(|(ix, slot)| {
            let provider = slot.provider;
            SettingsGroup::new()
                .title(provider.name())
                .footer(footer(provider))
                .feedback(slot.feedback.as_ref())
                .row(settings_row(
                    "访问密钥",
                    None,
                    inline_input(&slot.input.field, true, true, &p),
                    &p,
                ))
                .row(
                    SettingsActionRow::new(("open-key-token", ix), "前往获取密钥")
                        .build(&p)
                        .on_click(move |_, _, cx| cx.open_url(provider.token_page())),
                )
                .row(
                    SettingsActionRow::new(("verify-key-token", ix), "验证密钥")
                        .loading(slot.verifying)
                        .build(&p)
                        .on_click(cx.listener(move |this, _, _, cx| this.verify(ix, cx))),
                )
                .build(&p)
        });

        let mapper_slot = self.data_files.read(cx).slot(ManagedDatabase::VnMapper);
        let mapper_status = mapper_slot.status_summary();
        let mapper_downloading = mapper_slot.downloading;
        let mapper_action_label = mapper_slot
            .progress_label()
            .unwrap_or_else(|| "更新映射数据库".to_string());
        let mapper_feedback = mapper_slot.feedback.clone();

        let mapper_group = SettingsGroup::new()
            .title("本地映射库")
            .footer("PotatoDBMapper 用于离线关联 VNDB / Bangumi 与 Steam AppID 及中文别名，更新后立即生效。")
            .feedback(mapper_feedback.as_ref())
            .row(settings_row(
                "当前状态",
                None,
                div()
                    .text_size(px(14.))
                    .text_color(p.ink_secondary)
                    .child(mapper_status),
                &p,
            ))
            .row(
                SettingsActionRow::new("update-vn-mapper-db", mapper_action_label)
                    .loading(mapper_downloading)
                    .build(&p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.data_files
                            .update(cx, |df, cx| df.start_update(ManagedDatabase::VnMapper, cx));
                    })),
            )
            .build(&p);

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .children(groups)
            .child(mapper_group)
    }
}

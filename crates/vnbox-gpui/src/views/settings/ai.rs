use std::time::Duration;

use crate::ui::input::{InputState, TextareaState};
use gpui::{Context, Entity, Render, Subscription, Window, div, prelude::*, px};
use vnbox_core::data_files::ManagedDatabase;
use vnbox_core::llm::LlmEndpoint;
use vnbox_core::models::AiModelSettings;
use vnbox_core::net::{self, TextResponse};

use super::bound_input::BoundInput;
use crate::gpui_tokio::Tokio;
use crate::state::data_files::DataFilesState;
use crate::state::settings::{SettingsEvent, SettingsState};
use crate::ui::settings::{
    Feedback, LiquidSlider, LiquidToggle, SettingsActionRow, SettingsGroup, inline_input,
    inline_textarea, settings_row, settings_row_vertical,
};
use crate::ui::theme::Palette;

fn api_key_placeholder(ai: &AiModelSettings) -> &'static str {
    if ai.provider == "ollama" {
        "无需填写"
    } else {
        "输入访问密钥"
    }
}

pub struct AiModelSection {
    settings: Entity<SettingsState>,
    data_files: Entity<DataFilesState>,
    base_url: BoundInput<InputState>,
    api_key: BoundInput<InputState>,
    model: BoundInput<InputState>,
    search_persona_prompt: BoundInput<TextareaState>,
    testing_api: bool,
    api_feedback: Option<Feedback>,
    search_feedback: Option<Feedback>,
    _subscriptions: [Subscription; 3],
}

impl AiModelSection {
    pub fn new(
        settings: Entity<SettingsState>,
        data_files: Entity<DataFilesState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let key_placeholder = api_key_placeholder(&settings.read(cx).settings.ai);
        let base_url = BoundInput::new(
            &settings,
            |s: InputState| s,
            |s| &s.settings.ai.base_url,
            |s, v, cx| s.update_ai(|a| a.base_url = v, cx),
            window,
            cx,
        );
        let api_key = BoundInput::new(
            &settings,
            |s: InputState| s.masked(true).placeholder(key_placeholder),
            |s| &s.settings.ai.api_key,
            |s, v, cx| s.update_ai(|a| a.api_key = v, cx),
            window,
            cx,
        );
        let model = BoundInput::new(
            &settings,
            |s: InputState| s,
            |s| &s.settings.ai.model,
            |s, v, cx| s.update_ai(|a| a.model = v, cx),
            window,
            cx,
        );
        let search_persona_prompt = BoundInput::new(
            &settings,
            |s: TextareaState| {
                s.rows(5)
                    .placeholder("输入检索助手的人格与回答风格提示词...")
            },
            |s| &s.settings.ai.search_persona_prompt,
            |s, v, cx| s.update_ai(|a| a.search_persona_prompt = v, cx),
            window,
            cx,
        );
        let sync_placeholder = cx.subscribe_in(
            &settings,
            window,
            |this, settings, event: &SettingsEvent, window, cx| {
                if event.is_reload() {
                    let placeholder = api_key_placeholder(&settings.read(cx).settings.ai);
                    this.api_key
                        .field
                        .update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
                }
            },
        );

        let observe_settings = cx.observe(&settings, |_, _, cx| cx.notify());
        let observe_data_files = cx.observe(&data_files, |_, _, cx| cx.notify());

        Self {
            settings,
            data_files,
            base_url,
            api_key,
            model,
            search_persona_prompt,
            testing_api: false,
            api_feedback: None,
            search_feedback: None,
            _subscriptions: [observe_settings, sync_placeholder, observe_data_files],
        }
    }

    fn test_llm_api(&mut self, cx: &mut Context<Self>) {
        if self.testing_api {
            return;
        }
        let endpoint = match LlmEndpoint::from_settings(&self.settings.read(cx).settings.ai) {
            Ok(endpoint) => endpoint,
            Err(msg) => {
                self.api_feedback = Some(Feedback::error(msg));
                cx.notify();
                return;
            }
        };

        self.testing_api = true;
        self.api_feedback = None;
        cx.notify();

        let url = format!("{}/models", endpoint.base_url);
        let headers = [("Authorization", format!("Bearer {}", endpoint.api_key))];
        let model = endpoint.model;
        let req = Tokio::spawn(cx, async move {
            net::get_text(&url, &headers, Duration::from_secs(5), None).await
        });
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |state, cx| {
                state.testing_api = false;
                state.api_feedback =
                    Some(result.map_or_else(Feedback::error, |r| probe_feedback(r, &model)));
                cx.notify();
            });
        })
        .detach();
    }
}

fn probe_feedback(response: Result<TextResponse, String>, model: &str) -> Feedback {
    match response.map(|r| r.status) {
        Err(_) => Feedback::warning(format!("无法连接到服务（{model}），请检查网络或服务地址。")),
        Ok(200..=299) => Feedback::success(format!("连接正常（{model}）。")),
        Ok(401 | 403) => Feedback::error("访问密钥无效，请核对后重试。"),
        Ok(_) => Feedback::warning("服务响应异常，请检查服务地址或稍后重试。"),
    }
}

impl Render for AiModelSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);
        let ai = self.settings.read(cx).settings.ai.clone();
        let max_steps = ai.search_max_steps.clamp(1, 10);

        let llm_group = SettingsGroup::new()
            .title("AI 服务")
            .footer("密钥仅保存在本机，供简介翻译与游戏库检索助手共用；使用本地 Ollama 时可留空。")
            .feedback(self.api_feedback.as_ref())
            .row(settings_row(
                "服务地址",
                None,
                inline_input(&self.base_url.field, true, false, &p),
                &p,
            ))
            .row(settings_row(
                "访问密钥",
                None,
                inline_input(&self.api_key.field, true, true, &p),
                &p,
            ))
            .row(settings_row(
                "模型",
                None,
                inline_input(&self.model.field, true, false, &p),
                &p,
            ))
            .row(
                SettingsActionRow::new("test-llm-api", "测试连接")
                    .loading(self.testing_api)
                    .build(&p)
                    .on_click(cx.listener(|this, _, _, cx| this.test_llm_api(cx))),
            )
            .build(&p);

        let temp_row = div()
            .flex()
            .min_h(px(54.))
            .items_center()
            .gap_4()
            .px_5()
            .py_3()
            .child(
                div().flex_1().child(
                    LiquidSlider::new("ai-temp-slider", ai.temperature as f32, 0.0, 1.5)
                        .step(0.1)
                        .on_change(cx.listener(|this, &val, _, cx| {
                            let rounded = (f64::from(val) * 10.0).round() / 10.0;
                            this.settings.update(cx, |s, cx| {
                                if (s.settings.ai.temperature - rounded).abs() > 1e-4 {
                                    s.update_ai(|a| a.temperature = rounded, cx);
                                }
                            });
                        })),
                ),
            )
            .child(
                div()
                    .w(px(36.))
                    .flex_shrink_0()
                    .text_right()
                    .font_family("Consolas")
                    .text_size(px(15.))
                    .text_color(p.ink_secondary)
                    .child(format!("{:.1}", ai.temperature)),
            );
        let temp_group = SettingsGroup::new()
            .title("温度")
            .footer("数值越高，表达越灵活。")
            .row(temp_row)
            .build(&p);

        let automation_group = SettingsGroup::new()
            .title("自动翻译")
            .footer("获取到的游戏简介为外文时，自动翻译为简体中文。")
            .row(settings_row(
                "自动翻译外文简介",
                None,
                LiquidToggle::new("toggle-auto-translate", ai.auto_translate_summary).on_change(
                    cx.listener(|this, &next, _, cx| {
                        this.settings.update(cx, |s, cx| {
                            s.update_ai(|a| a.auto_translate_summary = next, cx);
                        });
                    }),
                ),
                &p,
            ))
            .build(&p);

        let steps_control = div()
            .flex()
            .w(px(220.))
            .items_center()
            .gap_3()
            .child(
                div().flex_1().child(
                    LiquidSlider::new("ai-search-steps-slider", max_steps as f32, 1.0, 10.0)
                        .step(1.0)
                        .on_change(cx.listener(|this, &val: &f32, _, cx| {
                            let next = (val.round() as u32).clamp(1, 10);
                            this.settings.update(cx, |s, cx| {
                                if s.settings.ai.search_max_steps != next {
                                    s.update_ai(|a| a.search_max_steps = next, cx);
                                }
                            });
                        })),
                ),
            )
            .child(
                div()
                    .w(px(40.))
                    .flex_shrink_0()
                    .text_right()
                    .font_family("Consolas")
                    .text_size(px(14.))
                    .text_color(p.ink_secondary)
                    .child(format!("{max_steps} 步")),
            );

        let search_group = SettingsGroup::new()
            .title("检索助手")
            .footer("控制检索助手连续调用工具的循环上限，并自定义其人格与回答风格。")
            .feedback(self.search_feedback.as_ref())
            .row(settings_row(
                "最大迭代步数",
                Some("防止连续调用工具消耗过多额度".into()),
                steps_control,
                &p,
            ))
            .row(settings_row_vertical(
                "人格提示词",
                Some("自定义助手的语气、人设与表达风格".into()),
                inline_textarea(&self.search_persona_prompt.field, 120., true, &p),
                &p,
            ))
            .row(
                SettingsActionRow::new("reset-search-persona-prompt", "恢复默认人格提示词")
                    .build(&p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings
                            .update(cx, |s, cx| s.reset_search_persona_prompt(cx));
                        this.search_feedback = Some(Feedback::success("已恢复默认人格提示词。"));
                        cx.notify();
                    })),
            )
            .build(&p);

        let db_slot = self.data_files.read(cx).slot(ManagedDatabase::VnSearch);
        let db_status = db_slot.status_summary();
        let db_downloading = db_slot.downloading;
        let db_available = db_slot.status.is_available();
        let db_action_label = db_slot.progress_label().unwrap_or_else(|| {
            if db_available {
                "更新检索数据库".to_string()
            } else {
                "下载检索数据库".to_string()
            }
        });
        let db_feedback = db_slot.feedback.clone();

        let search_db_group = SettingsGroup::new()
            .title("VNDB 检索数据库")
            .footer("AI 检索助手依赖本地 VNDB 数据库，下载或更新后立即生效。")
            .feedback(db_feedback.as_ref())
            .row(settings_row(
                "当前状态",
                None,
                div()
                    .text_size(px(14.))
                    .text_color(if db_available {
                        p.ink_secondary
                    } else {
                        p.warning
                    })
                    .child(db_status),
                &p,
            ))
            .row(
                SettingsActionRow::new("download-vn-search-db", db_action_label)
                    .loading(db_downloading)
                    .build(&p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.data_files
                            .update(cx, |df, cx| df.start_update(ManagedDatabase::VnSearch, cx));
                    })),
            )
            .build(&p);

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(llm_group)
            .child(temp_group)
            .child(automation_group)
            .child(search_db_group)
            .child(search_group)
    }
}

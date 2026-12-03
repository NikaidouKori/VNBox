//! 在线检索 VNDB / Bangumi 元数据并应用到当前游戏。

use crate::ui::icon::Icon;
use crate::ui::input::{InputEvent, InputState};
use gpui::{
    AppContext as _, ClickEvent, Context, Div, Entity, FontWeight, IntoElement, ObjectFit, Render,
    SharedString, Subscription, Task, Window, div, img, prelude::*, px, relative,
};
use gpui_kit::assets::IconName;
use vnbox_core::scraper::{
    self, MetadataUpdateOptions, ScrapeOptions, ScrapeSource, ScrapedMetadata,
};

use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::covers::{Cover, CoverStore};
use crate::state::library::LibraryState;
use crate::state::settings::SettingsState;
use crate::ui::settings::{
    BadgeTone, Dropdown, Feedback, LiquidToggle, PillActionState, PopoverItem, SettingsActionRow,
    SettingsGroup, badge, inline_input, pill_action, settings_row,
};
use crate::ui::theme::Palette;

/// 应用候选前补全详情的请求超时上限。
const AUTO_SOURCE: &str = "auto";

pub struct ScrapePanel {
    game_id: String,
    library: Entity<LibraryState>,
    settings: Entity<SettingsState>,
    query: Entity<InputState>,
    covers: Entity<CoverStore>,
    source: SharedString,
    overwrite_description: bool,
    merge_tags: bool,
    searching: bool,
    candidates: Vec<ScrapedMetadata>,
    applying: Option<String>,
    applied: Option<String>,
    feedback: Option<Feedback>,
    search_task: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl ScrapePanel {
    pub fn new(
        game_id: String,
        library: Entity<LibraryState>,
        settings: Entity<SettingsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_query = library
            .read(cx)
            .find_game(&game_id)
            .map(|g| {
                g.game
                    .original_title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| g.game.title.clone())
            })
            .unwrap_or_default();
        let query = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("输入游戏名称或作品编号");
            input.set_value(initial_query, window, cx);
            input
        });
        let cache_dir = AppServices::get(cx).app_data_dir.join("image_cache");
        let covers = cx.new(|_| CoverStore::new(cache_dir));
        let subscriptions = [
            cx.observe(&covers, |_, _, cx| cx.notify()),
            cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.search(cx);
                }
            }),
        ];
        Self {
            game_id,
            library,
            settings,
            query,
            covers,
            source: AUTO_SOURCE.into(),
            overwrite_description: true,
            merge_tags: true,
            searching: false,
            candidates: Vec::new(),
            applying: None,
            applied: None,
            feedback: None,
            search_task: None,
            _subscriptions: subscriptions,
        }
    }

    fn scrape_options(&self, cx: &Context<Self>) -> ScrapeOptions {
        ScrapeOptions::from_settings(&self.settings.read(cx).settings.scrapers)
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if self.searching || self.applying.is_some() {
            return;
        }
        let query = self.query.read(cx).value().trim().to_string();
        if query.is_empty() {
            self.feedback = Some(Feedback::warning("请先输入游戏名称或作品编号。"));
            cx.notify();
            return;
        }
        self.searching = true;
        self.feedback = None;
        self.applied = None;

        let opts = self.scrape_options(cx);
        let filter = ScrapeSource::from_id(&self.source);
        let job = Tokio::spawn(
            cx,
            async move { scraper::search(&query, filter, &opts).await },
        );
        self.search_task = Some(cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                this.searching = false;
                match result {
                    Ok(result) => {
                        let errors = result.error_text();
                        let suffix = if errors.is_empty() {
                            String::new()
                        } else {
                            format!("（{errors}）")
                        };
                        this.feedback = Some(if result.candidates.is_empty() {
                            Feedback::warning(if errors.is_empty() {
                                "未找到匹配的游戏资料，可尝试输入日文原名或 VNDB / Bangumi 编号。"
                                    .into()
                            } else {
                                errors
                            })
                        } else {
                            Feedback::success(format!(
                                "找到 {} 条匹配资料。{suffix}",
                                result.candidates.len()
                            ))
                        });
                        let urls: Vec<String> = result
                            .candidates
                            .iter()
                            .filter_map(|c| c.cover_url.clone())
                            .collect();
                        this.covers
                            .update(cx, |c, cx| c.ensure(urls.iter().map(String::as_str), cx));
                        this.candidates = result.candidates;
                    }
                    Err(err) => {
                        this.feedback = Some(Feedback::warning(format!(
                            "搜索失败，请检查网络连接：{err}"
                        )));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn apply(&mut self, candidate: ScrapedMetadata, cx: &mut Context<Self>) {
        if self.applying.is_some() {
            return;
        }
        self.applying = Some(candidate.id.clone());
        cx.notify();

        let settings = self.settings.read(cx).settings.clone();
        let scrapers = settings.scrapers;
        let ai = settings.ai;
        let opts = ScrapeOptions::from_settings(&scrapers);
        let proxy = opts.proxy().map(str::to_string);
        let update_opts = MetadataUpdateOptions {
            overwrite_description: self.overwrite_description,
            merge_tags: self.merge_tags,
            download_fanart: scrapers.download_fanart,
        };
        let enrich = Tokio::spawn(cx, async move {
            scraper::enrich_candidate(candidate, &opts).await
        });
        let (library, game_id) = (self.library.clone(), self.game_id.clone());
        cx.spawn(async move |this, cx| {
            let outcome = match enrich.await {
                Ok(enriched) => {
                    let patch = enriched.to_update_input(&update_opts);
                    let save = library.update(cx, |l, cx| {
                        l.apply_scraped_metadata(game_id, patch, proxy, ai, cx)
                    });
                    save.await.map(|()| enriched)
                }
                Err(err) => Err(err),
            };
            let _ = this.update(cx, |this, cx| {
                this.applying = None;
                this.feedback = Some(match outcome {
                    Ok(enriched) => {
                        let message =
                            format!("已应用来自「{}」的游戏资料。", enriched.source.name());
                        this.applied = Some(enriched.id.clone());
                        if let Some(slot) = this.candidates.iter_mut().find(|c| c.id == enriched.id)
                        {
                            *slot = enriched;
                        }
                        Feedback::success(message)
                    }
                    Err(err) => Feedback::warning(format!("应用游戏资料失败，请重试：{err}")),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn source_items() -> Vec<PopoverItem> {
        std::iter::once(
            PopoverItem::new(AUTO_SOURCE, "全部来源").described("同时搜索 VNDB 与 Bangumi"),
        )
        .chain(
            ScrapeSource::ALL
                .iter()
                .map(|s| PopoverItem::new(s.id(), s.name()).described(s.domain())),
        )
        .collect()
    }

    fn cover_box(&self, candidate: &ScrapedMetadata, p: &Palette, cx: &Context<Self>) -> Div {
        let fallback = {
            let (bg, color) = (p.recessed, p.ink_tertiary);
            move || {
                div()
                    .flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .bg(bg)
                    .child(Icon::new(IconName::Globe).size(px(18.)).text_color(color))
                    .into_any_element()
            }
        };
        let cover = candidate
            .cover_url
            .as_deref()
            .map(|url| self.covers.read(cx).get(url));
        div()
            .flex()
            .flex_shrink_0()
            .w(px(48.))
            .h(px(64.))
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(12.))
            .bg(p.recessed)
            .child(match cover {
                Some(Cover::Ready(path)) => img(path)
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(fallback)
                    .into_any_element(),
                _ => fallback(),
            })
    }

    fn candidate_row(
        &self,
        ix: usize,
        candidate: &ScrapedMetadata,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let is_applied = self.applied.as_deref() == Some(candidate.id.as_str());
        let is_applying = self.applying.as_deref() == Some(candidate.id.as_str());
        let meta_line = [
            candidate.developer.as_deref(),
            candidate.release_date.as_deref(),
            candidate.engine.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");

        let (label, icon, state) = if is_applied {
            ("已应用", Some(IconName::Check), PillActionState::Done)
        } else if is_applying {
            ("应用中...", None, PillActionState::Busy)
        } else {
            ("应用", None, PillActionState::Primary)
        };
        let target = candidate.clone();
        let button = pill_action(("scrape-apply", ix), label, icon, state, p);
        let button = if matches!(state, PillActionState::Primary) {
            button.on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.apply(target.clone(), cx)),
            )
        } else {
            button
        };

        let head = div()
            .flex()
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(badge(candidate.source.name(), BadgeTone::Accent, p))
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .text_size(px(11.5))
                                    .text_color(p.ink_tertiary)
                                    .child(format!("匹配度 {}%", candidate.match_score)),
                            )
                            .children(candidate.rating.map(|rating| {
                                div()
                                    .font_family("Consolas")
                                    .text_size(px(11.5))
                                    .text_color(p.warning)
                                    .child(format!("★ {rating:.1}"))
                            })),
                    )
                    .child(
                        div()
                            .mt_1()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.ink)
                            .child(candidate.title.clone()),
                    )
                    .when(!meta_line.is_empty(), |el| {
                        el.child(
                            div()
                                .mt(px(2.))
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(p.ink_secondary)
                                .child(meta_line),
                        )
                    }),
            )
            .child(button);

        div()
            .flex()
            .items_start()
            .gap(px(14.))
            .px_5()
            .py(px(14.))
            .child(self.cover_box(candidate, p, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(10.))
                    .child(head)
                    .children(candidate.description.clone().map(|desc| {
                        div()
                            .line_clamp(2)
                            .text_size(px(12.5))
                            .line_height(relative(1.5))
                            .text_color(p.ink_secondary)
                            .child(desc)
                    }))
                    .when(!candidate.tags.is_empty(), |el| {
                        el.child(
                            div().flex().flex_wrap().gap(px(6.)).children(
                                candidate
                                    .tags
                                    .iter()
                                    .take(6)
                                    .map(|tag| badge(tag.clone(), BadgeTone::Neutral, p)),
                            ),
                        )
                    }),
            )
    }
}

impl Render for ScrapePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::get(cx);

        let search_group = SettingsGroup::new()
            .title("在线搜索")
            .feedback(self.feedback.as_ref())
            .footer("支持按日文原名、中文译名，或 VNDB / Bangumi 作品编号搜索。")
            .row(settings_row(
                "搜索关键词",
                None,
                inline_input(&self.query, false, false, &p),
                &p,
            ))
            .row(settings_row(
                "资料来源",
                None,
                Dropdown::new("scrape-source", Self::source_items(), self.source.clone())
                    .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                        this.source = value.clone();
                        cx.notify();
                    })),
                &p,
            ))
            .row(settings_row(
                "覆盖剧情简介",
                None,
                LiquidToggle::new("scrape-overwrite-desc", self.overwrite_description).on_change(
                    cx.listener(|this, &next, _, cx| {
                        this.overwrite_description = next;
                        cx.notify();
                    }),
                ),
                &p,
            ))
            .row(settings_row(
                "保留并合并已有标签",
                None,
                LiquidToggle::new("scrape-merge-tags", self.merge_tags).on_change(cx.listener(
                    |this, &next, _, cx| {
                        this.merge_tags = next;
                        cx.notify();
                    },
                )),
                &p,
            ))
            .row(
                SettingsActionRow::new(
                    "scrape-search",
                    if self.searching {
                        "正在搜索..."
                    } else {
                        "搜索游戏资料"
                    },
                )
                .loading(self.searching)
                .disabled(self.applying.is_some())
                .build(&p)
                .when(!self.searching && self.applying.is_none(), |el| {
                    el.on_click(cx.listener(|this, _, _, cx| this.search(cx)))
                }),
            )
            .build(&p);

        let body = if self.candidates.is_empty() {
            (!self.searching).then(|| {
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .py_4()
                    .text_size(px(13.))
                    .text_color(p.ink_tertiary)
                    .child(Icon::new(IconName::Search).size(px(14.)))
                    .child("暂无搜索结果")
            })
        } else {
            Some(
                div().child(
                    SettingsGroup::new()
                        .title("搜索结果")
                        .header_right(format!("{} 条匹配", self.candidates.len()))
                        .rows(
                            self.candidates
                                .iter()
                                .enumerate()
                                .map(|(ix, c)| self.candidate_row(ix, c, &p, cx)),
                        )
                        .build(&p),
                ),
            )
        };

        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(search_group)
            .children(body)
    }
}

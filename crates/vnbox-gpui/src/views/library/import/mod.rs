//! 游戏导入流程：
//! 选择 `.exe` 直接入库，或解压压缩包（自动尝试密码本 / 手动输入密码）后选择可执行文件，入库后可选刮削元数据。

mod dialogs;
mod paths;

use std::path::PathBuf;

use crate::ui::input::{InputEvent, InputState};
use gpui::{Context, Entity, Render, Subscription, Task, Window, div, prelude::*};
use tokio::sync::mpsc;
use vnbox_core::extractor::{ExtractProgress, ExtractStage};
use vnbox_core::scraper::{self, MetadataUpdateOptions, ScrapeOptions, ScrapedMetadata};
use vnbox_core::services::extractor::{self, ExtractArchiveRequest, ExtractProgressEvent};
use vnbox_core::services::library::{CreateGameInput, GameWithTags};
use vnbox_core::services::name_extractor;

use self::paths::{
    derive_archive_folder_name, is_executable_path, resolve_executable_selection,
    select_name_extraction_input, split_path,
};
use crate::gpui_tokio::Tokio;
use crate::services::AppServices;
use crate::state::covers::CoverStore;
use crate::state::library::LibraryState;
use crate::state::settings::SettingsState;
use crate::ui::motion::{Presence, SPRING_SECTION};
use crate::ui::theme::Palette;
use crate::ui::toast::{ToastTone, toast};
use crate::utils::{pick_file, pick_file_in_dir};

#[derive(Clone)]
pub(super) struct ExtractProgressState {
    pub archive_name: String,
    pub progress: Option<ExtractProgress>,
}

#[derive(Clone)]
pub(super) struct PasswordPromptState {
    pub archive_name: String,
    pub error_message: Option<String>,
    pub save_to_book: bool,
}

#[derive(Clone)]
pub(super) struct ImportErrorState {
    pub title: String,
    pub message: String,
}

#[derive(Clone)]
pub(super) struct ScrapePromptState {
    pub game: GameWithTags,
    pub searching: bool,
    pub applying: bool,
    pub candidates: Vec<ScrapedMetadata>,
    pub selected_id: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Clone)]
struct PendingPasswordEntry {
    password: String,
    note: String,
    save_to_book: bool,
    depth: usize,
}

#[derive(Clone)]
struct ActiveExtractContext {
    source_path: String,
    archive_name: String,
    output_dir: String,
    manual_passwords: Vec<PendingPasswordEntry>,
    failed_depth: usize,
}

fn is_password_error(message: &str) -> bool {
    message.contains("密码")
}

fn error_or(err: String, fallback: &'static str) -> String {
    if err.trim().is_empty() {
        fallback.into()
    } else {
        err
    }
}

pub struct GameImportFlow {
    library: Entity<LibraryState>,
    settings: Entity<SettingsState>,
    covers: Entity<CoverStore>,
    password_input: Entity<InputState>,
    note_input: Entity<InputState>,
    scrape_query_input: Entity<InputState>,
    busy: bool,
    active_extract: Option<ActiveExtractContext>,
    extract_progress: Presence<ExtractProgressState>,
    password_prompt: Presence<PasswordPromptState>,
    scrape_prompt: Presence<ScrapePromptState>,
    error_dialog: Presence<ImportErrorState>,
    scrape_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl GameImportFlow {
    pub fn new(
        library: Entity<LibraryState>,
        settings: Entity<SettingsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let cache_dir = AppServices::get(cx).app_data_dir.join("image_cache");
        let covers = cx.new(|_| CoverStore::new(cache_dir));
        let password_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入解压密码"));
        let note_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("备注（选填，如来源站点）"));
        let scrape_query_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入游戏名称、原名或作品编号"));

        let subscriptions = vec![
            cx.observe(&covers, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &password_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.submit_password(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &note_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.submit_password(window, cx);
                    }
                },
            ),
            cx.subscribe(
                &scrape_query_input,
                |this, _, event: &InputEvent, cx| match event {
                    InputEvent::PressEnter { .. } => this.search_metadata(cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            ),
        ];

        Self {
            library,
            settings,
            covers,
            password_input,
            note_input,
            scrape_query_input,
            busy: false,
            active_extract: None,
            extract_progress: Presence::closed(),
            password_prompt: Presence::closed(),
            scrape_prompt: Presence::closed(),
            error_dialog: Presence::closed(),
            scrape_task: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// 处理 Escape 键：返回 `true` 表示当前弹窗已消费该按键（包括不可关闭的解压进度弹窗）。
    pub fn handle_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.error_dialog.is_open() {
            self.dismiss_error(cx);
            return true;
        }
        if self.scrape_prompt.is_open() {
            if self.scrape_prompt.open_value().is_some_and(|p| !p.applying) {
                self.skip_scrape(cx);
            }
            return true;
        }
        if self.password_prompt.is_open() {
            self.cancel_password_prompt(cx);
            return true;
        }
        self.extract_progress.is_open()
    }

    /// 结束整个导入流程并可选展示错误弹窗。
    fn finish_import(&mut self, error: Option<ImportErrorState>, cx: &mut Context<Self>) {
        self.active_extract = None;
        self.extract_progress
            .exit_with(SPRING_SECTION, cx, |v| &mut v.extract_progress);
        self.password_prompt
            .exit_with(SPRING_SECTION, cx, |v| &mut v.password_prompt);
        self.busy = false;
        if let Some(err) = error {
            self.error_dialog.enter(err);
        }
        cx.notify();
    }

    /// 入口：弹出文件选择器，选择 `.exe` 直接入库，其他文件走压缩包检查与解压流程。
    pub fn start_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error_dialog
            .exit_with(SPRING_SECTION, cx, |v| &mut v.error_dialog);
        cx.notify();

        let picked = pick_file(cx, "选择游戏程序或压缩包");
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = picked.await else {
                let _ = this.update(cx, |this, cx| {
                    this.busy = false;
                    cx.notify();
                });
                return;
            };
            let selected = path.to_string_lossy().into_owned();
            if selected.trim().is_empty() {
                let _ = this.update(cx, |this, cx| {
                    this.busy = false;
                    cx.notify();
                });
                return;
            }
            if is_executable_path(&selected) {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.import_executable(selected, None, window, cx);
                });
                return;
            }

            let (_, file_name) = split_path(&selected);
            let archive_name = if file_name.is_empty() {
                selected.clone()
            } else {
                file_name
            };
            let Ok((resource_dir, default_install_dir)) = this.update(cx, |this, cx| {
                this.extract_progress.enter(ExtractProgressState {
                    archive_name: archive_name.clone(),
                    progress: None,
                });
                cx.notify();
                let resource_dir = AppServices::get(cx).resource_dir.clone();
                let default_dir = this
                    .settings
                    .read(cx)
                    .settings
                    .appearance
                    .default_install_dir
                    .clone();
                (resource_dir, default_dir)
            }) else {
                return;
            };

            let source_for_inspect = selected.clone();
            let inspect_job = cx.update(|_, cx| {
                Tokio::run(cx, async move {
                    extractor::inspect_archive(resource_dir.as_deref(), source_for_inspect).await
                })
            });
            let Ok(inspect_task) = inspect_job else {
                return;
            };

            match inspect_task.await {
                Ok(inspection) => {
                    if !inspection.missing_parts.is_empty() {
                        let missing = inspection.missing_parts.join("、");
                        let _ = this.update(cx, |this, cx| {
                            this.finish_import(
                                Some(ImportErrorState {
                                    title: "缺少分卷文件".into(),
                                    message: format!("缺少部分分卷文件，无法解压：{missing}"),
                                }),
                                cx,
                            );
                        });
                        return;
                    }
                    let entry = if inspection.entry_path.is_empty() {
                        selected.as_str()
                    } else {
                        inspection.entry_path.as_str()
                    };
                    let folder_name = derive_archive_folder_name(entry, inspection.is_disguised);
                    let preferred_dir = (!default_install_dir.trim().is_empty())
                        .then_some(default_install_dir.as_str());
                    let output_dir = extractor::resolve_extract_output_dir(
                        &selected,
                        preferred_dir,
                        &folder_name,
                    );
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.run_extraction(
                            ActiveExtractContext {
                                source_path: selected,
                                archive_name,
                                output_dir,
                                manual_passwords: Vec::new(),
                                failed_depth: 0,
                            },
                            false,
                            window,
                            cx,
                        );
                    });
                }
                Err(err) => {
                    let message = error_or(err, "导入游戏失败，请重试。");
                    let _ = this.update(cx, |this, cx| {
                        this.finish_import(
                            Some(ImportErrorState {
                                title: "导入失败".into(),
                                message,
                            }),
                            cx,
                        );
                    });
                }
            }
        })
        .detach();
    }

    fn run_extraction(
        &mut self,
        ctx: ActiveExtractContext,
        had_manual_attempt: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_extract = Some(ctx.clone());
        self.password_prompt
            .exit_with(SPRING_SECTION, cx, |v| &mut v.password_prompt);
        self.extract_progress.enter(ExtractProgressState {
            archive_name: ctx.archive_name.clone(),
            progress: None,
        });
        cx.notify();

        let store = AppServices::store(cx);
        let resource_dir = AppServices::get(cx).resource_dir.clone();
        let request = ExtractArchiveRequest {
            task_id: None,
            source_path: ctx.source_path.clone(),
            output_dir: ctx.output_dir.clone(),
            password: None,
            passwords: Some(
                ctx.manual_passwords
                    .iter()
                    .map(|e| e.password.clone())
                    .collect(),
            ),
            use_password_book: Some(true),
            extract_nested: Some(true),
            max_nested_depth: None,
            delete_nested_archives: Some(true),
            delete_source_after_extract: Some(false),
            overwrite: Some(true),
        };

        let (tx, mut rx) = mpsc::unbounded_channel::<ExtractProgressEvent>();
        let extract_task = Tokio::run(cx, async move {
            extractor::extract_archive(&store, resource_dir.as_deref(), request, move |ev| {
                let _ = tx.send(ev);
            })
            .await
        });

        let archive_name = ctx.archive_name.clone();
        let progress_reader = cx.spawn(async move |this, cx| {
            let mut last_depth = 0usize;
            while let Some(event) = rx.recv().await {
                last_depth = event.progress.depth;
                let archive = archive_name.clone();
                let _ = this.update(cx, |this, cx| {
                    if let Some(state) = this.extract_progress.value_mut() {
                        state.archive_name = archive;
                        let mut progress = event.progress;
                        if progress.current_file.is_none()
                            && matches!(
                                progress.stage,
                                ExtractStage::Extracting
                                    | ExtractStage::ExtractingNested
                                    | ExtractStage::Completed
                            )
                        {
                            progress.current_file = state
                                .progress
                                .as_ref()
                                .and_then(|prev| prev.current_file.clone());
                        }
                        state.progress = Some(progress);
                        cx.notify();
                    }
                });
            }
            last_depth
        });

        cx.spawn_in(window, async move |this, cx| {
            let result = extract_task.await;
            let last_depth = progress_reader.await;

            match result {
                Ok(extracted) => {
                    let output_dir = extracted.output_dir;
                    let _ = this.update(cx, |this, cx| {
                        this.save_passwords_to_book(&ctx.manual_passwords, cx);
                        this.active_extract = None;
                        this.extract_progress
                            .exit_with(SPRING_SECTION, cx, |v| &mut v.extract_progress);
                        cx.notify();
                    });

                    let initial_dir = PathBuf::from(&output_dir);
                    loop {
                        let picked = cx
                            .update(|_, cx| {
                                pick_file_in_dir(
                                    cx,
                                    "选择解压后的游戏程序",
                                    Some(initial_dir.clone()),
                                )
                            })
                            .ok();
                        let Some(picked_fut) = picked else {
                            return;
                        };
                        match picked_fut.await {
                            Some(path) if !path.as_os_str().is_empty() => {
                                let exe_path = path.to_string_lossy().into_owned();
                                if !is_executable_path(&exe_path) {
                                    let _ = cx.update(|_, cx| {
                                        toast(
                                            cx,
                                            ToastTone::Error,
                                            "请选择 .exe 格式的游戏启动程序",
                                        );
                                    });
                                    continue;
                                }
                                let _ = this.update_in(cx, |this, window, cx| {
                                    this.import_executable(exe_path, Some(output_dir), window, cx);
                                });
                                break;
                            }
                            _ => {
                                let _ = this.update(cx, |this, cx| {
                                    this.busy = false;
                                    cx.notify();
                                });
                                break;
                            }
                        }
                    }
                }
                Err(err) => {
                    let message = error_or(err, "解压失败，请检查压缩包是否完整或密码是否正确。");
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.extract_progress
                            .exit_with(SPRING_SECTION, cx, |v| &mut v.extract_progress);

                        if !is_password_error(&message) {
                            this.finish_import(
                                Some(ImportErrorState {
                                    title: "解压失败".into(),
                                    message,
                                }),
                                cx,
                            );
                            return;
                        }

                        // 丢弃当前失败层刚才输入的错误密码，避免后续误保存到密码本；随后弹出密码框
                        let kept_passwords = ctx
                            .manual_passwords
                            .into_iter()
                            .filter(|entry| entry.depth < last_depth)
                            .collect();
                        let same_depth_retry = had_manual_attempt && last_depth == ctx.failed_depth;
                        let archive_name = ctx.archive_name.clone();
                        this.active_extract = Some(ActiveExtractContext {
                            manual_passwords: kept_passwords,
                            failed_depth: last_depth,
                            ..ctx
                        });
                        this.password_input.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                        this.note_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.password_prompt.enter(PasswordPromptState {
                            archive_name,
                            error_message: same_depth_retry
                                .then(|| "密码不正确，请重新输入。".into()),
                            save_to_book: true,
                        });
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn save_passwords_to_book(&self, entries: &[PendingPasswordEntry], cx: &mut Context<Self>) {
        let to_save: Vec<&PendingPasswordEntry> =
            entries.iter().filter(|e| e.save_to_book).collect();
        if to_save.is_empty() {
            return;
        }
        self.settings.update(cx, |settings, cx| {
            for entry in to_save {
                settings.add_password(&entry.password, &entry.note, cx);
            }
        });
    }

    /// 通过内置 Q4 多任务模型从可执行文件名或其上层目录名提取游戏标题，入库后进入刮削弹窗。
    fn import_executable(
        &mut self,
        exe_path: String,
        base_dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dir, exe_rel_path) = resolve_executable_selection(&exe_path, base_dir.as_deref());
        let raw_target_name = select_name_extraction_input(&exe_path, base_dir.as_deref());

        let services = AppServices::get(cx);
        let extractor_state = services.name_extractor.clone();
        let resource_dir = services.resource_dir.clone();
        let raw_for_model = raw_target_name.clone();
        let exe_for_model = exe_path.clone();

        let extract_title_task = Tokio::run(cx, async move {
            name_extractor::extract_game_title(
                extractor_state,
                resource_dir,
                raw_for_model,
                Some(exe_for_model),
            )
            .await
        });

        cx.spawn_in(window, async move |this, cx| {
            let title = match extract_title_task.await {
                Ok(res) if !res.title.trim().is_empty() => res.title.trim().to_string(),
                _ => raw_target_name,
            };

            let input = CreateGameInput {
                title,
                original_title: None,
                developer: None,
                vndb_id: None,
                bangumi_id: None,
                install_dir: dir,
                exe_rel_path: Some(exe_rel_path),
                cover_path: None,
                bg_path: None,
                release_date: None,
                engine: None,
                language: None,
                length_minutes: None,
                external_rating: None,
                description: None,
                disk_size_bytes: None,
                favorite: None,
                tags: None,
                aliases: None,
            };

            let Ok(create_task) = this.update(cx, |this, cx| {
                this.library
                    .update(cx, |lib, cx| lib.create_game(input, cx))
            }) else {
                return;
            };

            match create_task.await {
                Ok(created) => {
                    let initial_query = created.game.title.clone();
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.scrape_query_input.update(cx, |input, cx| {
                            input.set_value(initial_query.clone(), window, cx);
                        });
                        this.run_metadata_search(created, initial_query, cx);
                    });
                }
                Err(err) => {
                    let message = error_or(err, "导入游戏失败，请重试。");
                    let _ = this.update(cx, |this, cx| {
                        this.finish_import(
                            Some(ImportErrorState {
                                title: "导入失败".into(),
                                message,
                            }),
                            cx,
                        );
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn toggle_save_password(&mut self, cx: &mut Context<Self>) {
        if let Some(prompt) = self.password_prompt.value_mut() {
            prompt.save_to_book = !prompt.save_to_book;
            cx.notify();
        }
    }

    pub(super) fn submit_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.password_prompt.is_open() {
            return;
        }
        let password = self.password_input.read(cx).value().trim().to_string();
        if password.is_empty() {
            self.password_input.update(cx, |i, cx| i.focus(window, cx));
            return;
        }
        let Some(mut ctx) = self.active_extract.clone() else {
            return;
        };
        let save_to_book = self
            .password_prompt
            .open_value()
            .is_some_and(|p| p.save_to_book);
        let note = self.note_input.read(cx).value().trim().to_string();

        ctx.manual_passwords
            .retain(|item| item.password != password);
        ctx.manual_passwords.push(PendingPasswordEntry {
            password,
            note,
            save_to_book,
            depth: ctx.failed_depth,
        });
        self.run_extraction(ctx, true, window, cx);
    }

    pub(super) fn cancel_password_prompt(&mut self, cx: &mut Context<Self>) {
        if !self.password_prompt.is_open() {
            return;
        }
        self.finish_import(None, cx);
    }

    pub(super) fn search_metadata(&mut self, cx: &mut Context<Self>) {
        let Some(game) = self
            .scrape_prompt
            .open_value()
            .filter(|p| !p.applying)
            .map(|p| p.game.clone())
        else {
            return;
        };
        let query = self.scrape_query_input.read(cx).value().to_string();
        self.run_metadata_search(game, query, cx);
    }

    fn run_metadata_search(
        &mut self,
        game: GameWithTags,
        raw_query: String,
        cx: &mut Context<Self>,
    ) {
        let query = raw_query.trim().to_string();
        self.scrape_task = None;

        if query.is_empty() {
            if let Some(prompt) = self.scrape_prompt.value_mut() {
                prompt.searching = false;
                prompt.error_message = Some("请输入游戏名称、原名或作品编号。".into());
                cx.notify();
            }
            return;
        }

        let game_id = game.game.id.clone();
        self.scrape_prompt.enter(ScrapePromptState {
            game,
            searching: true,
            applying: false,
            candidates: Vec::new(),
            selected_id: None,
            error_message: None,
        });
        cx.notify();

        let opts = ScrapeOptions::from_settings(&self.settings.read(cx).settings.scrapers);
        let job = Tokio::spawn(
            cx,
            async move { scraper::search(&query, None, &opts).await },
        );

        self.scrape_task = Some(cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                let is_same_game = this
                    .scrape_prompt
                    .open_value()
                    .is_some_and(|p| p.game.game.id == game_id);
                if !is_same_game {
                    return;
                }

                match result {
                    Ok(res) => {
                        let urls: Vec<String> = res
                            .candidates
                            .iter()
                            .filter_map(|c| c.cover_url.clone())
                            .collect();
                        this.covers
                            .update(cx, |c, cx| c.ensure(urls.iter().map(String::as_str), cx));

                        let first_id = res.candidates.first().map(|c| c.id.clone());
                        let err_msg = if res.candidates.is_empty() {
                            let errors = res.error_text();
                            Some(if errors.is_empty() {
                                "未找到匹配的游戏资料，可修改关键词重试或跳过。".into()
                            } else {
                                errors
                            })
                        } else {
                            None
                        };

                        if let Some(prompt) = this.scrape_prompt.value_mut() {
                            prompt.searching = false;
                            prompt.candidates = res.candidates;
                            prompt.selected_id = first_id;
                            prompt.error_message = err_msg;
                        }
                    }
                    Err(err) => {
                        if let Some(prompt) = this.scrape_prompt.value_mut() {
                            prompt.searching = false;
                            prompt.candidates.clear();
                            prompt.selected_id = None;
                            prompt.error_message =
                                Some(error_or(err, "搜索失败，请检查网络后重试，或点击跳过。"));
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn select_candidate(&mut self, candidate_id: String, cx: &mut Context<Self>) {
        if let Some(prompt) = self.scrape_prompt.value_mut()
            && !prompt.applying
        {
            prompt.selected_id = Some(candidate_id);
            cx.notify();
        }
    }

    pub(super) fn apply_candidate(&mut self, candidate_id: Option<String>, cx: &mut Context<Self>) {
        let Some(prompt) = self.scrape_prompt.open_value().filter(|p| !p.applying) else {
            return;
        };
        let target_id = candidate_id.or_else(|| prompt.selected_id.clone());
        let Some(candidate) = target_id
            .as_deref()
            .and_then(|id| prompt.candidates.iter().find(|c| c.id == id))
            .cloned()
        else {
            return;
        };
        let game_id = prompt.game.game.id.clone();

        self.scrape_task = None;
        if let Some(prompt) = self.scrape_prompt.value_mut() {
            prompt.selected_id = Some(candidate.id.clone());
            prompt.applying = true;
            prompt.error_message = None;
        }
        cx.notify();

        let settings = self.settings.read(cx).settings.clone();
        let scrapers = settings.scrapers;
        let ai = settings.ai;
        let opts = ScrapeOptions::from_settings(&scrapers);
        let proxy = opts.proxy().map(str::to_string);
        let update_opts = MetadataUpdateOptions {
            overwrite_description: true,
            merge_tags: false,
            download_fanart: scrapers.download_fanart,
        };

        let enrich = Tokio::spawn(cx, async move {
            scraper::enrich_candidate(candidate, &opts).await
        });
        let library = self.library.clone();

        cx.spawn(async move |this, cx| {
            let outcome = match enrich.await {
                Ok(enriched) => {
                    let title = enriched.title.clone();
                    let patch = enriched.to_update_input(&update_opts);
                    let save = library.update(cx, |l, cx| {
                        l.apply_scraped_metadata(game_id, patch, proxy, ai, cx)
                    });
                    save.await.map(|()| title)
                }
                Err(err) => Err(err),
            };

            let _ = this.update(cx, |this, cx| {
                match outcome {
                    Ok(title) => {
                        toast(
                            cx,
                            ToastTone::Success,
                            format!("已导入「{title}」并补全游戏资料"),
                        );
                        this.scrape_prompt
                            .exit_with(SPRING_SECTION, cx, |v| &mut v.scrape_prompt);
                        this.busy = false;
                    }
                    Err(err) => {
                        if let Some(prompt) = this.scrape_prompt.value_mut() {
                            prompt.applying = false;
                            prompt.error_message =
                                Some(error_or(err, "保存游戏资料失败，请重试或跳过。"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn skip_scrape(&mut self, cx: &mut Context<Self>) {
        let Some(title) = self
            .scrape_prompt
            .open_value()
            .filter(|p| !p.applying)
            .map(|p| p.game.game.title.clone())
        else {
            return;
        };
        self.scrape_task = None;
        toast(cx, ToastTone::Success, format!("已导入「{title}」"));
        self.scrape_prompt
            .exit_with(SPRING_SECTION, cx, |v| &mut v.scrape_prompt);
        self.busy = false;
        cx.notify();
    }

    pub(super) fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        if self
            .error_dialog
            .exit_with(SPRING_SECTION, cx, |v| &mut v.error_dialog)
        {
            cx.notify();
        }
    }
}

impl Render for GameImportFlow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.extract_progress.is_mounted()
            && !self.password_prompt.is_mounted()
            && !self.scrape_prompt.is_mounted()
            && !self.error_dialog.is_mounted()
        {
            return gpui::Empty.into_any_element();
        }
        let p = Palette::get(cx);
        div()
            .absolute()
            .inset_0()
            .children(self.render_extract_progress_dialog(&p))
            .children(self.render_password_prompt_dialog(&p, cx))
            .children(self.render_scrape_prompt_dialog(&p, cx))
            .children(self.render_error_dialog(&p, cx))
            .into_any_element()
    }
}

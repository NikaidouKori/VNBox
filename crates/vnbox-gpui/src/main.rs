// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod gpui_tokio;
mod services;
mod state;
mod ui;
mod utils;
mod views;

use gpui::{Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};

use crate::assets::AppAssets;
use crate::services::AppServices;
use crate::state::appearance::AppearanceState;
use crate::state::settings::SettingsState;
use crate::views::app::RootApp;

fn main() {
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_tokio::init(cx);

            if let Err(err) = AppServices::init(cx) {
                eprintln!("初始化 VNBox 核心服务失败：{err}");
                cx.quit();
                return;
            }

            // 在创建并显示主窗口前完成设置读取、壁纸预解码与默认横幅缓存加载，避免首帧闪烁或卡顿。
            let initial_settings = SettingsState::load_initial(cx);
            let app_data_dir = &AppServices::get(cx).app_data_dir;
            let initial_background =
                AppearanceState::preload_background(app_data_dir, &initial_settings);
            let initial_fanart =
                AppearanceState::preload_default_fanart(app_data_dir, &initial_settings);

            let bounds = Bounds::centered(None, size(px(1280.), px(780.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("VNBox".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        RootApp::new(
                            initial_settings,
                            initial_background,
                            initial_fanart,
                            window,
                            cx,
                        )
                    })
                },
            )
            .expect("Failed to open VNBox window");
        });
}

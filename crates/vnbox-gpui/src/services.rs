use std::path::PathBuf;

use gpui::{App, Global};
use vnbox_core::db::{self, Store};
use vnbox_core::launcher::RunningGamesState;
use vnbox_core::name_extractor::NameExtractorState;
use vnbox_core::save_finder::SaveFinderState;

#[derive(Clone)]
pub struct AppServices {
    pub store: Store,
    pub running_games: RunningGamesState,
    pub save_finder: SaveFinderState,
    pub name_extractor: NameExtractorState,
    pub app_data_dir: PathBuf,
    pub resource_dir: Option<PathBuf>,
}

impl Global for AppServices {}

impl AppServices {
    pub fn init(cx: &mut App) -> anyhow::Result<()> {
        let app_data_dir = resolve_app_data_dir();
        let store =
            db::init_store(&app_data_dir).map_err(|e| anyhow::anyhow!("{}", e.into_message()))?;
        let resource_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|p| p.join("resources")))
            .filter(|p| p.is_dir());

        vnbox_core::data_files::configure_paths(app_data_dir.clone(), resource_dir.clone());

        cx.set_global(Self {
            store,
            running_games: RunningGamesState::default(),
            save_finder: SaveFinderState::default(),
            name_extractor: NameExtractorState,
            app_data_dir,
            resource_dir,
        });
        Ok(())
    }

    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn store(cx: &App) -> Store {
        Self::get(cx).store.clone()
    }

    pub fn set_store(cx: &mut App, store: Store) {
        cx.global_mut::<Self>().store = store;
    }
}

fn resolve_app_data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("VNBOX_DATA_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom.trim());
    }
    std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("VNBox")
}

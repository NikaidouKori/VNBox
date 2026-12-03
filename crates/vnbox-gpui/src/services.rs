use std::ops::Deref;

use gpui::{App, Global};
use vnbox_core::db::Store;
use vnbox_core::services::app::CoreServices;

/// [`CoreServices`] 的 GPUI 全局包装。
pub struct AppServices(CoreServices);

impl Global for AppServices {}

impl Deref for AppServices {
    type Target = CoreServices;

    fn deref(&self) -> &CoreServices {
        &self.0
    }
}

impl AppServices {
    pub fn init(cx: &mut App) -> anyhow::Result<()> {
        let core = CoreServices::init().map_err(|e| anyhow::anyhow!("{}", e.into_message()))?;
        cx.set_global(Self(core));
        Ok(())
    }

    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// 克隆一份核心服务句柄（可移入后台任务）。
    pub fn core(cx: &App) -> CoreServices {
        Self::get(cx).0.clone()
    }

    pub fn store(cx: &App) -> Store {
        Self::get(cx).store.clone()
    }

    pub fn set_store(cx: &mut App, store: Store) {
        cx.global_mut::<Self>().0.store = store;
    }
}

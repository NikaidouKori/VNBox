//! 与 UI 框架无关的图片处理与本地缓存：横幅 `.vnbg` 预计算缓存、感知亮度网格、远程封面缓存。
//! 所有输出帧均为 BGRA 像素顺序，UI 层可直接包装为绘制纹理。

mod cover;
mod hero;

pub use cover::{
    CoverCache, CoverStatus, PendingDownload, cover_cache_path, prefetch_cover_to_cache,
};
pub use hero::{
    HeroImage, ImageRegion, LIGHT_LUMA_THRESHOLD, LumaGrid, analyze_image_is_light,
    decode_bgra_frames, default_fanart_cache_path, fnv1a_hex, hero_cache_path,
    is_supported_image_path, read_hero_cache, remove_hero_cache, write_hero_cache_from_bytes,
    write_hero_cache_from_path,
};

/// 远程封面缓存子目录。
pub const IMAGE_CACHE_SUBDIR: &str = "image_cache";

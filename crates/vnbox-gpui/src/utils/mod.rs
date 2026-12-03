//! 与 UI 无关的纯辅助函数。

mod files;
mod format;
mod image;
mod time;

pub use files::{
    file_name_of, pick_file, pick_file_in_dir, pick_files, pick_folder, strip_archive_extension,
};
pub use format::{format_bytes, format_playtime, format_unix_date, join_windows_path};
pub use image::{
    ImageRegion, LIGHT_LUMA_THRESHOLD, LumaGrid, analyze_image_is_light, build_vertical_fade_mask,
    decode_render_image, default_fanart_cache_path, hero_cache_path, is_supported_image_path,
    read_hero_cache, remove_hero_cache, write_hero_cache_from_bytes, write_hero_cache_from_path,
};
pub(crate) use image::{fnv1a_hex, temp_sibling_path};
pub use time::{format_short_datetime, unix_to_iso};

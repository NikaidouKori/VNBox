//! 与业务无关的 UI 辅助函数：系统文件选择框、展示格式化与纹理包装。

mod files;
mod format;
mod image;
mod time;

pub use files::{pick_file, pick_file_in_dir, pick_files, pick_folder};
pub use format::{format_bytes, format_playtime, format_unix_date};
pub use image::{build_vertical_fade_mask, hero_render, render_image};
pub use time::{format_short_datetime, unix_to_iso};

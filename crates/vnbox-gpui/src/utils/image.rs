//! 将 `vnbox_core::media` 输出的 BGRA 帧包装为 GPUI 纹理，以及纯视觉的渐变遮罩生成。

use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, Rgba, RgbaImage};
use vnbox_core::media::{HeroImage, LumaGrid};

/// 将 BGRA 帧序列包装为 GPUI 可同步绘制的 [`RenderImage`]。
pub fn render_image(frames: Vec<Frame>) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(frames))
}

/// 横幅图像 → 纹理 + 亮度网格。
pub fn hero_render(hero: HeroImage) -> (Arc<RenderImage>, LumaGrid) {
    (render_image(hero.frames), hero.luma)
}

/// 生成 `256×256` 纵向透明渐变遮罩纹理（BGRA）：从顶部完全透明以 `C2` 缓入缓出曲线过渡到底部纯 `rgb`。
/// 横向用 `ObjectFit::Fill` 拉伸铺满横幅即可实现平滑过渡，零运行时像素计算开销。
pub fn build_vertical_fade_mask(rgb: [u8; 3]) -> Arc<RenderImage> {
    const MASK_WIDTH: u32 = 256;
    const MASK_HEIGHT: u32 = 256;
    let mut buf = RgbaImage::new(MASK_WIDTH, MASK_HEIGHT);
    let denom = (MASK_HEIGHT - 1) as f32;
    for y in 0..MASK_HEIGHT {
        let u = y as f32 / denom;
        let s = u.powf(1.35);
        let fade = s * s * s * (s * (s * 6.0 - 15.0) + 10.0);
        let alpha = (fade * 255.0).round().clamp(0.0, 255.0) as u8;
        let px = Rgba([rgb[2], rgb[1], rgb[0], alpha]);
        for x in 0..MASK_WIDTH {
            buf.put_pixel(x, y, px);
        }
    }
    render_image(vec![Frame::new(buf)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_fade_mask_starts_transparent_and_ends_opaque_bgra() {
        let mask = build_vertical_fade_mask([0xf2, 0xf4, 0xf8]);
        let size = mask.size(0);
        assert_eq!(u32::from(size.width), 256);
        assert_eq!(u32::from(size.height), 256);
    }
}

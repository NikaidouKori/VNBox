use std::fs::{self, File};
use std::io::{BufWriter, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use image::codecs::webp::WebPDecoder;
use image::imageops::{self, FilterType};
use image::{AnimationDecoder, Delay, Frame, ImageFormat, ImageReader, Limits, Rgba, RgbaImage};

/// 全图 / 区域色调分析时的降采样边长（直接按均匀网格取样，避免全图插值遍历）。
const SAMPLE_SIZE: u32 = 48;
/// 亮 / 暗主题判定的默认感知亮度阈值。
pub const LIGHT_LUMA_THRESHOLD: f64 = 0.52;

/// 横幅预计算缓存子目录与默认横幅缓存文件名。
const HERO_CACHE_SUBDIR: &str = "hero_cache";
const DEFAULT_FANART_CACHE_FILE: &str = "default_fanart.vnbg";
const HERO_CACHE_MAGIC: &[u8; 8] = b"VNBG0001";
const MAX_HERO_STATIC_WIDTH: u32 = 1920;
const MAX_HERO_STATIC_HEIGHT: u32 = 1080;
const MAX_HERO_ANIM_WIDTH: u32 = 960;
const MAX_HERO_ANIM_HEIGHT: u32 = 540;
const MAX_CACHE_DIMENSION: u32 = 4096;
const MAX_CACHE_FRAMES: u32 = 600;

/// 归一化（0..1）的图片裁剪区域。
#[derive(Clone, Copy, Debug)]
pub struct ImageRegion {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// 已解码的 BGRA 帧序列与对应的降采样亮度网格。
pub struct HeroImage {
    pub frames: Vec<Frame>,
    pub luma: LumaGrid,
}

pub fn is_supported_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

fn avg_luma_rgba(rgba: &RgbaImage) -> Option<f64> {
    // 基于 ITU-R BT.709 感知亮度（按 alpha 加权）。
    let (luma_sum, weight_sum) = rgba
        .pixels()
        .map(|px| px.0.map(|c| f64::from(c) / 255.0))
        .filter(|[_, _, _, a]| *a > 0.01)
        .fold((0.0, 0.0), |(luma, weight), [r, g, b, a]| {
            (
                luma + (0.2126 * r + 0.7152 * g + 0.0722 * b) * a,
                weight + a,
            )
        });

    (weight_sum > 0.0).then(|| luma_sum / weight_sum)
}

/// 图片的降采样感知亮度网格（48×48），支持按 `ObjectFit::Cover` 可见区域即时计算局部亮度。
#[derive(Clone)]
pub struct LumaGrid {
    aspect: f32,
    samples: Arc<[(f32, f32)]>,
}

impl LumaGrid {
    fn from_rgba(rgba: &RgbaImage) -> Option<Self> {
        let (w, h) = rgba.dimensions();
        if w == 0 || h == 0 {
            return None;
        }
        let mut samples = Vec::with_capacity((SAMPLE_SIZE * SAMPLE_SIZE) as usize);
        for sy in 0..SAMPLE_SIZE {
            let y = (u64::from(sy) * u64::from(h) / u64::from(SAMPLE_SIZE)) as u32;
            for sx in 0..SAMPLE_SIZE {
                let x = (u64::from(sx) * u64::from(w) / u64::from(SAMPLE_SIZE)) as u32;
                let [r, g, b, a] = rgba.get_pixel(x, y).0.map(|c| f32::from(c) / 255.0);
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                samples.push((luma, a));
            }
        }
        Some(Self {
            aspect: w as f32 / h as f32,
            samples: samples.into(),
        })
    }

    /// 按 `ObjectFit::Cover` 将容器内的归一化区域映射回原图可见区域，返回平均感知亮度。
    pub fn cover_region_luma(
        &self,
        region: ImageRegion,
        box_width: f32,
        box_height: f32,
    ) -> Option<f64> {
        let (vis_x, vis_y, vis_w, vis_h) = if box_width > 0. && box_height > 0. {
            let box_aspect = box_width / box_height;
            if self.aspect > box_aspect {
                let w = box_aspect / self.aspect;
                ((1. - w) * 0.5, 0., w, 1.)
            } else {
                let h = self.aspect / box_aspect;
                (0., (1. - h) * 0.5, 1., h)
            }
        } else {
            (0., 0., 1., 1.)
        };

        let x0 = (vis_x + region.x.clamp(0., 1.) * vis_w).clamp(0., 1.);
        let y0 = (vis_y + region.y.clamp(0., 1.) * vis_h).clamp(0., 1.);
        let x1 = (x0 + region.width.clamp(0., 1.) * vis_w).clamp(x0, 1.);
        let y1 = (y0 + region.height.clamp(0., 1.) * vis_h).clamp(y0, 1.);

        let n = SAMPLE_SIZE as usize;
        let sx0 = ((x0 * n as f32).floor() as usize).min(n - 1);
        let sy0 = ((y0 * n as f32).floor() as usize).min(n - 1);
        let sx1 = ((x1 * n as f32).ceil() as usize).clamp(sx0 + 1, n);
        let sy1 = ((y1 * n as f32).ceil() as usize).clamp(sy0 + 1, n);

        let (mut luma_sum, mut weight_sum) = (0.0_f64, 0.0_f64);
        for sy in sy0..sy1 {
            let row = sy * n;
            for sx in sx0..sx1 {
                let (luma, a) = self.samples[row + sx];
                if a > 0.01 {
                    luma_sum += f64::from(luma) * f64::from(a);
                    weight_sum += f64::from(a);
                }
            }
        }
        (weight_sum > 0.0).then(|| luma_sum / weight_sum)
    }

    /// 可见区域是否为亮调（无有效像素时返回 `None`）。
    pub fn is_light_region(
        &self,
        region: ImageRegion,
        box_width: f32,
        box_height: f32,
    ) -> Option<bool> {
        self.cover_region_luma(region, box_width, box_height)
            .map(|l| l >= LIGHT_LUMA_THRESHOLD)
    }
}

/// 降采样后计算图片平均感知亮度，判断是否为亮调图片。
pub fn analyze_image_is_light(path: &Path) -> Option<bool> {
    let img = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let small = img
        .resize_exact(SAMPLE_SIZE, SAMPLE_SIZE, FilterType::Nearest)
        .to_rgba8();
    avg_luma_rgba(&small).map(|luma| luma >= LIGHT_LUMA_THRESHOLD)
}

fn rgba_to_bgra(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

fn decode_rgba_frames_from_bytes(bytes: &[u8]) -> Option<Vec<Frame>> {
    let format = image::guess_format(bytes).ok()?;
    let frames: Vec<Frame> = match format {
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if decoder.has_animation() {
                let _ = decoder.set_background_color(Rgba([0, 0, 0, 0]));
                let frames: Vec<Frame> = decoder
                    .into_frames()
                    .filter_map(Result::ok)
                    .take(MAX_CACHE_FRAMES as usize)
                    .collect();
                if frames.is_empty() {
                    return None;
                }
                frames
            } else {
                let rgba = image::DynamicImage::from_decoder(decoder)
                    .ok()?
                    .into_rgba8();
                vec![Frame::new(rgba)]
            }
        }
        _ => {
            let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
            let mut limits = Limits::default();
            limits.max_image_width = Some(16_384);
            limits.max_image_height = Some(16_384);
            limits.max_alloc = Some(512 * 1024 * 1024);
            reader.limits(limits);
            let rgba = reader.decode().ok()?.into_rgba8();
            vec![Frame::new(rgba)]
        }
    };
    Some(frames)
}

/// 将本地图片解码为 BGRA 帧序列（支持 PNG / JPEG / 静态与动图 WebP）。
pub fn decode_bgra_frames(path: &Path) -> Option<Vec<Frame>> {
    let bytes = fs::read(path).ok()?;
    let mut frames = decode_rgba_frames_from_bytes(&bytes)?;
    for frame in &mut frames {
        rgba_to_bgra(frame.buffer_mut().as_mut());
    }
    Some(frames)
}

/// 64 位 FNV-1a 哈希（十六进制），用作缓存文件名。
pub fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// 根据游戏横幅配置值（本地路径或远程 URL）定位对应的预计算缓存文件。
pub fn hero_cache_path(app_data_dir: &Path, source: &str) -> PathBuf {
    app_data_dir
        .join(HERO_CACHE_SUBDIR)
        .join(format!("{}.vnbg", fnv1a_hex(source.trim())))
}

/// 全局默认横幅的预计算缓存文件路径。
pub fn default_fanart_cache_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir
        .join(HERO_CACHE_SUBDIR)
        .join(DEFAULT_FANART_CACHE_FILE)
}

/// 删除指定横幅源对应的预计算缓存文件（不存在时静默忽略）。
pub fn remove_hero_cache(app_data_dir: &Path, source: &str) {
    let trimmed = source.trim();
    if !trimmed.is_empty() {
        let _ = fs::remove_file(hero_cache_path(app_data_dir, trimmed));
    }
}

fn fit_within(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    if width <= max_width && height <= max_height {
        return (width, height);
    }
    let scale =
        (f64::from(max_width) / f64::from(width)).min(f64::from(max_height) / f64::from(height));
    let next_w = ((f64::from(width) * scale).round() as u32).clamp(1, max_width);
    let next_h = ((f64::from(height) * scale).round() as u32).clamp(1, max_height);
    (next_w, next_h)
}

pub(crate) fn temp_sibling_path(target: &Path, fallback_stem: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let stem = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(fallback_stem);
    target.with_file_name(format!(".{stem}.{}.{n}.tmp", std::process::id()))
}

/// 解码横幅图片字节流，完成尺寸收敛、亮度网格提取与 BGRA 像素转换后原子落盘为 `.vnbg` 预计算文件。
pub fn write_hero_cache_from_bytes(bytes: &[u8], cache_path: &Path) -> Result<HeroImage, String> {
    let raw_frames =
        decode_rgba_frames_from_bytes(bytes).ok_or_else(|| "无法读取横幅图片".to_string())?;
    let luma = LumaGrid::from_rgba(raw_frames[0].buffer())
        .ok_or_else(|| "横幅图片尺寸无效".to_string())?;

    let (max_w, max_h) = if raw_frames.len() > 1 {
        (MAX_HERO_ANIM_WIDTH, MAX_HERO_ANIM_HEIGHT)
    } else {
        (MAX_HERO_STATIC_WIDTH, MAX_HERO_STATIC_HEIGHT)
    };

    let mut bgra_frames = Vec::with_capacity(raw_frames.len());
    for frame in raw_frames {
        let delay = frame.delay();
        let rgba = frame.into_buffer();
        let (w, h) = rgba.dimensions();
        if w == 0 || h == 0 {
            return Err("横幅图片尺寸无效".into());
        }
        let (target_w, target_h) = fit_within(w, h, max_w, max_h);
        let mut buf = if (target_w, target_h) == (w, h) {
            rgba
        } else {
            imageops::resize(&rgba, target_w, target_h, FilterType::Triangle)
        };
        rgba_to_bgra(buf.as_mut());
        bgra_frames.push(Frame::from_parts(buf, 0, 0, delay));
    }

    if let Some(parent) = cache_path.parent() {
        fs::create_dir_all(parent).map_err(|_| "保存横幅图片失败".to_string())?;
    }
    let tmp_path = temp_sibling_path(cache_path, "hero.vnbg");
    let write_res = (|| -> std::io::Result<()> {
        let file = File::create(&tmp_path)?;
        let mut writer = BufWriter::new(file);
        writer.write_all(HERO_CACHE_MAGIC)?;
        writer.write_all(&luma.aspect.to_le_bytes())?;
        writer.write_all(&(luma.samples.len() as u32).to_le_bytes())?;
        for &(l, a) in luma.samples.iter() {
            writer.write_all(&l.to_le_bytes())?;
            writer.write_all(&a.to_le_bytes())?;
        }
        writer.write_all(&(bgra_frames.len() as u32).to_le_bytes())?;
        for frame in &bgra_frames {
            let (w, h) = frame.buffer().dimensions();
            let (numer, denom) = frame.delay().numer_denom_ms();
            writer.write_all(&w.to_le_bytes())?;
            writer.write_all(&h.to_le_bytes())?;
            writer.write_all(&numer.to_le_bytes())?;
            writer.write_all(&denom.to_le_bytes())?;
            writer.write_all(frame.buffer().as_raw())?;
        }
        writer.flush()
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("保存横幅图片失败".into());
    }
    if fs::rename(&tmp_path, cache_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("保存横幅图片失败".into());
    }

    Ok(HeroImage {
        frames: bgra_frames,
        luma,
    })
}

/// 从本地原图文件构建并落盘 `.vnbg` 横幅预计算缓存。
pub fn write_hero_cache_from_path(
    source_path: &Path,
    cache_path: &Path,
) -> Result<HeroImage, String> {
    let bytes = fs::read(source_path).map_err(|_| "无法读取所选的横幅图片".to_string())?;
    write_hero_cache_from_bytes(&bytes, cache_path)
}

/// 直接读取已预计算的 `.vnbg` 文件，零图像解码与零像素转换得到 BGRA 帧与亮度网格。
pub fn read_hero_cache(cache_path: &Path) -> Option<HeroImage> {
    let mut file = File::open(cache_path).ok()?;
    let mut header = [0u8; 16];
    file.read_exact(&mut header).ok()?;
    if &header[0..8] != HERO_CACHE_MAGIC {
        return None;
    }
    let aspect = f32::from_le_bytes(header[8..12].try_into().ok()?);
    let sample_count = u32::from_le_bytes(header[12..16].try_into().ok()?) as usize;
    let expected_samples = (SAMPLE_SIZE * SAMPLE_SIZE) as usize;
    if !aspect.is_finite() || aspect <= 0.0 || sample_count != expected_samples {
        return None;
    }

    let mut sample_bytes = vec![0u8; sample_count * 8];
    file.read_exact(&mut sample_bytes).ok()?;
    let mut samples = Vec::with_capacity(sample_count);
    for chunk in sample_bytes.as_chunks::<8>().0 {
        let l = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let a = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        samples.push((l, a));
    }
    let luma = LumaGrid {
        aspect,
        samples: samples.into(),
    };

    let mut count_buf = [0u8; 4];
    file.read_exact(&mut count_buf).ok()?;
    let frame_count = u32::from_le_bytes(count_buf);
    if !(1..=MAX_CACHE_FRAMES).contains(&frame_count) {
        return None;
    }

    let mut frames = Vec::with_capacity(frame_count as usize);
    for _ in 0..frame_count {
        let mut frame_hdr = [0u8; 16];
        file.read_exact(&mut frame_hdr).ok()?;
        let w = u32::from_le_bytes(frame_hdr[0..4].try_into().ok()?);
        let h = u32::from_le_bytes(frame_hdr[4..8].try_into().ok()?);
        let numer = u32::from_le_bytes(frame_hdr[8..12].try_into().ok()?);
        let denom = u32::from_le_bytes(frame_hdr[12..16].try_into().ok()?);
        if w == 0 || w > MAX_CACHE_DIMENSION || h == 0 || h > MAX_CACHE_DIMENSION {
            return None;
        }
        let byte_len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        let mut raw = vec![0u8; byte_len];
        file.read_exact(&mut raw).ok()?;
        let buf = RgbaImage::from_raw(w, h, raw)?;
        let delay = Delay::from_numer_denom_ms(numer, denom.max(1));
        frames.push(Frame::from_parts(buf, 0, 0, delay));
    }

    Some(HeroImage { frames, luma })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hero_cache_roundtrip_downscales_and_preserves_luma_grid() {
        let mut src = RgbaImage::new(2400, 1200);
        for y in 0..1200 {
            let px = if y < 600 {
                Rgba([245, 248, 250, 255])
            } else {
                Rgba([18, 20, 28, 255])
            };
            for x in 0..2400 {
                src.put_pixel(x, y, px);
            }
        }
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(src)
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();

        let dir =
            std::env::temp_dir().join(format!("vnbox-hero-cache-test-{}", std::process::id()));
        let cache_file = dir.join("sample.vnbg");
        let written = write_hero_cache_from_bytes(&png_bytes, &cache_file).unwrap();
        assert!(cache_file.is_file());
        assert_eq!(written.frames[0].buffer().dimensions(), (1920, 960));

        let loaded = read_hero_cache(&cache_file).expect("cache should load");
        assert_eq!(loaded.frames[0].buffer().dimensions(), (1920, 960));

        let top = ImageRegion {
            x: 0.0,
            y: 0.0,
            width: 0.35,
            height: 0.28,
        };
        let bottom = ImageRegion {
            x: 0.0,
            y: 0.55,
            width: 1.0,
            height: 0.45,
        };
        let top_luma = loaded.luma.cover_region_luma(top, 1280.0, 460.0).unwrap();
        let bottom_luma = loaded
            .luma
            .cover_region_luma(bottom, 1280.0, 460.0)
            .unwrap();
        assert!(top_luma >= LIGHT_LUMA_THRESHOLD);
        assert!(bottom_luma < LIGHT_LUMA_THRESHOLD);
        assert!(
            (top_luma - written.luma.cover_region_luma(top, 1280.0, 460.0).unwrap()).abs() < 1e-6
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_hero_cache_rejects_invalid_magic() {
        let path = std::env::temp_dir().join(format!("vnbox-bad-hero-{}.vnbg", std::process::id()));
        fs::write(&path, b"NOT_VNBG_DATA_00000000").unwrap();
        assert!(read_hero_cache(&path).is_none());
        let _ = fs::remove_file(&path);
    }
}

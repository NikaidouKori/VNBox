//! 纯 Rust UTF-8 字节级多尺度空洞卷积网络（`TitleByteTCN`）推理实现。
//!
//! 权重格式 `VNT1` 由 `model/vn_model/scripts/train_title_tcn.py` 导出：
//! - 零分词器（直接消费 UTF-8 字节 `0..=255`）
//! - 全部 Conv1d 卷积核采用逐输出通道对称 INT8 存储，加载时反量化为缓存友好的
//!   `[kernel][c_out][c_in]` 连续 F32 布局以充分触发 LLVM SIMD 自动向量化。

use std::fs;
use std::path::Path;

pub const TITLE_TCN_FILENAME: &str = "title_tcn.bin";
pub const TITLE_MAX_BYTES: usize = 320;
pub const NUM_TOKEN_LABELS: usize = 5;

const MAGIC: &[u8; 4] = b"VNT1";
const LAYER_NORM_EPS: f32 = 1e-5;

struct Conv1dLayer {
    c_out: usize,
    c_in: usize,
    kernel: usize,
    dilation: usize,
    padding: usize,
    /// 按 `[k][c_out][c_in]` 展平的权重，便于在每个时间步对连续 `c_in` 切片做向量化点积。
    weights: Vec<f32>,
    bias: Vec<f32>,
}

struct LayerNorm {
    weight: Vec<f32>,
    bias: Vec<f32>,
}

struct ResDilatedBlock {
    conv1: Conv1dLayer,
    norm1: LayerNorm,
    conv2: Conv1dLayer,
    norm2: LayerNorm,
}

pub struct TitleTcnModel {
    emb_dim: usize,
    channels: usize,
    /// `[256][emb_dim]`
    emb: Vec<f32>,
    stem_k3: Conv1dLayer,
    stem_k5: Conv1dLayer,
    stem_norm: LayerNorm,
    blocks: Vec<ResDilatedBlock>,
    /// `[NUM_TOKEN_LABELS][channels]`
    head_weight: Vec<f32>,
    /// `[NUM_TOKEN_LABELS]`
    head_bias: Vec<f32>,
}

/// 单个字符对应的原始字节区间及在模型输出序列中的起始字节位置。
#[derive(Debug, Clone, Copy)]
pub struct CharByteSpan {
    pub byte_start: usize,
    pub byte_end: usize,
}

impl TitleTcnModel {
    pub fn load(path: &Path) -> Result<Self, String> {
        let data = fs::read(path)
            .map_err(|e| format!("读取标题抽取模型失败 ({}): {e}", path.display()))?;
        Self::from_bytes(&data)
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        let mut r = BinReader::new(data);
        let magic = r.read_exact(4)?;
        if magic != MAGIC {
            return Err("标题抽取模型文件头无效（期望 VNT1）".to_string());
        }
        let version = r.read_u32()?;
        if version != 1 {
            return Err(format!("不支持的 VNT1 模型版本: {version}"));
        }
        let emb_dim = r.read_u32()? as usize;
        let channels = r.read_u32()? as usize;
        let num_blocks = r.read_u32()? as usize;
        let num_labels = r.read_u32()? as usize;
        if num_labels != NUM_TOKEN_LABELS || !channels.is_multiple_of(2) || channels == 0 {
            return Err(format!(
                "VNT1 超参数非法: emb_dim={emb_dim}, channels={channels}, num_labels={num_labels}"
            ));
        }

        let mut dilations = Vec::with_capacity(num_blocks);
        for _ in 0..num_blocks {
            dilations.push(r.read_u32()? as usize);
        }

        let emb = r.read_f32_vec(256 * emb_dim)?;
        let stem_k3 = read_conv1d_int8(&mut r, channels / 2, emb_dim, 3, 1)?;
        let stem_k5 = read_conv1d_int8(&mut r, channels / 2, emb_dim, 5, 1)?;
        let stem_norm = read_layer_norm(&mut r, channels)?;

        let mut blocks = Vec::with_capacity(num_blocks);
        for d in dilations {
            let conv1 = read_conv1d_int8(&mut r, channels, channels, 3, d)?;
            let norm1 = read_layer_norm(&mut r, channels)?;
            let conv2 = read_conv1d_int8(&mut r, channels, channels, 3, d)?;
            let norm2 = read_layer_norm(&mut r, channels)?;
            blocks.push(ResDilatedBlock {
                conv1,
                norm1,
                conv2,
                norm2,
            });
        }

        let head_weight = r.read_f32_vec(num_labels * channels)?;
        let head_bias = r.read_f32_vec(num_labels)?;

        if r.remaining() != 0 {
            return Err(format!("VNT1 文件尾存在未解析字节: {}", r.remaining()));
        }

        Ok(Self {
            emb_dim,
            channels,
            emb,
            stem_k3,
            stem_k5,
            stem_norm,
            blocks,
            head_weight,
            head_bias,
        })
    }

    /// 对原始 UTF-8 文本执行单次前向推理，返回每个字符对应的 `[byte_start..byte_end]`
    /// 及其 5 类 BIOES logits（仅在每个 UTF-8 字符起始字节处投影分类头）。
    pub fn infer_char_logits(
        &self,
        text: &str,
    ) -> (Vec<CharByteSpan>, Vec<[f32; NUM_TOKEN_LABELS]>) {
        // 按完整 UTF-8 字符边界截断至 TITLE_MAX_BYTES
        let mut char_spans = Vec::new();
        let mut trunc_len = 0usize;
        for (byte_start, ch) in text.char_indices() {
            let byte_end = byte_start + ch.len_utf8();
            if byte_end > TITLE_MAX_BYTES {
                break;
            }
            char_spans.push(CharByteSpan {
                byte_start,
                byte_end,
            });
            trunc_len = byte_end;
        }
        if char_spans.is_empty() {
            return (Vec::new(), Vec::new());
        }

        let bytes = &text.as_bytes()[..trunc_len];
        let seq_len = bytes.len();
        let c = self.channels;
        let half_c = c / 2;

        // 1. Embedding lookup -> [L, emb_dim]
        let mut emb_out = vec![0.0_f32; seq_len * self.emb_dim];
        for (t, &b) in bytes.iter().enumerate() {
            let src_off = (b as usize) * self.emb_dim;
            let dst_off = t * self.emb_dim;
            emb_out[dst_off..dst_off + self.emb_dim]
                .copy_from_slice(&self.emb[src_off..src_off + self.emb_dim]);
        }

        // 2. Multi-scale stem: concat(conv_k3, conv_k5) -> LayerNorm -> GELU
        let mut x = vec![0.0_f32; seq_len * c];
        conv1d_into(&self.stem_k3, &emb_out, seq_len, &mut x, c, 0);
        conv1d_into(&self.stem_k5, &emb_out, seq_len, &mut x, c, half_c);
        layer_norm_gelu_inplace(&mut x, seq_len, c, &self.stem_norm, true);

        // 3. 5 x Residual Dilated Conv Blocks (复用两块缓冲区避免热路径反复分配)
        let mut h1 = vec![0.0_f32; seq_len * c];
        let mut h2 = vec![0.0_f32; seq_len * c];
        for blk in &self.blocks {
            conv1d_into(&blk.conv1, &x, seq_len, &mut h1, c, 0);
            layer_norm_gelu_inplace(&mut h1, seq_len, c, &blk.norm1, true);
            conv1d_into(&blk.conv2, &h1, seq_len, &mut h2, c, 0);
            layer_norm_gelu_inplace(&mut h2, seq_len, c, &blk.norm2, false);
            for (dst, &delta) in x.iter_mut().zip(&h2) {
                *dst = gelu_exact(*dst + delta);
            }
        }

        // 4. 仅在每个字符的起始字节位置计算 5 类 BIOES logits
        let mut logits = Vec::with_capacity(char_spans.len());
        for span in &char_spans {
            let feat = &x[span.byte_start * c..(span.byte_start + 1) * c];
            let mut row = [0.0_f32; NUM_TOKEN_LABELS];
            for (cls, dst) in row.iter_mut().enumerate() {
                let w = &self.head_weight[cls * c..(cls + 1) * c];
                *dst = dot_f32(feat, w) + self.head_bias[cls];
            }
            logits.push(row);
        }

        (char_spans, logits)
    }
}

/// 1D 空洞卷积：`input [L, c_in]` -> 写入 `out[t * out_stride + out_offset .. +c_out]`。
fn conv1d_into(
    layer: &Conv1dLayer,
    input: &[f32],
    seq_len: usize,
    out: &mut [f32],
    out_stride: usize,
    out_offset: usize,
) {
    let c_in = layer.c_in;
    let c_out = layer.c_out;
    let pad = layer.padding as isize;
    let dil = layer.dilation as isize;
    let tap_stride = c_out * c_in;

    // 先填入 bias
    for t in 0..seq_len {
        let base = t * out_stride + out_offset;
        out[base..base + c_out].copy_from_slice(&layer.bias);
    }

    // 逐核抽头累加：对每个 tap `k`，权重 `[c_out, c_in]` 与输入 `[c_in]` 均严格内存连续
    for k in 0..layer.kernel {
        let shift = (k as isize) * dil - pad;
        let w_tap = &layer.weights[k * tap_stride..(k + 1) * tap_stride];

        let t_start = (-shift).max(0) as usize;
        let t_end = ((seq_len as isize) - shift).min(seq_len as isize).max(0) as usize;
        for t in t_start..t_end {
            let src_t = (t as isize + shift) as usize;
            let x_slice = &input[src_t * c_in..(src_t + 1) * c_in];
            let out_slice =
                &mut out[t * out_stride + out_offset..t * out_stride + out_offset + c_out];
            for (oc, acc) in out_slice.iter_mut().enumerate() {
                let w_row = &w_tap[oc * c_in..(oc + 1) * c_in];
                *acc += dot_f32(x_slice, w_row);
            }
        }
    }
}

#[inline(always)]
fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    let mut s0 = 0.0_f32;
    let mut s1 = 0.0_f32;
    let mut s2 = 0.0_f32;
    let mut s3 = 0.0_f32;
    let (chunks_a, rem_a) = a.as_chunks::<4>();
    let (chunks_b, rem_b) = b.as_chunks::<4>();
    for (ca, cb) in chunks_a.iter().zip(chunks_b) {
        s0 += ca[0] * cb[0];
        s1 += ca[1] * cb[1];
        s2 += ca[2] * cb[2];
        s3 += ca[3] * cb[3];
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for (&x, &y) in rem_a.iter().zip(rem_b) {
        sum += x * y;
    }
    sum
}

fn layer_norm_gelu_inplace(
    data: &mut [f32],
    seq_len: usize,
    channels: usize,
    norm: &LayerNorm,
    apply_gelu: bool,
) {
    let inv_c = 1.0_f32 / (channels as f32);
    for t in 0..seq_len {
        let row = &mut data[t * channels..(t + 1) * channels];
        let mean = row.iter().copied().sum::<f32>() * inv_c;
        let var = row
            .iter()
            .map(|&v| {
                let d = v - mean;
                d * d
            })
            .sum::<f32>()
            * inv_c;
        let inv_std = 1.0_f32 / (var + LAYER_NORM_EPS).sqrt();
        if apply_gelu {
            for ((v, &g), &b) in row.iter_mut().zip(&norm.weight).zip(&norm.bias) {
                let n = (*v - mean) * inv_std * g + b;
                *v = gelu_exact(n);
            }
        } else {
            for ((v, &g), &b) in row.iter_mut().zip(&norm.weight).zip(&norm.bias) {
                *v = (*v - mean) * inv_std * g + b;
            }
        }
    }
}

/// 精确 GELU：`0.5 * x * (1 + erf(x / sqrt(2)))`（Abramowitz & Stegun 7.1.26，误差 < 1.5e-7）。
#[inline(always)]
fn gelu_exact(x: f32) -> f32 {
    const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;
    0.5 * x * (1.0 + erff_approx(x * INV_SQRT2))
}

#[inline(always)]
fn erff_approx(x: f32) -> f32 {
    let sign = if x < 0.0 { -1.0_f32 } else { 1.0_f32 };
    let ax = x.abs();
    let t = 1.0_f32 / (1.0_f32 + 0.3275911_f32 * ax);
    let poly = (((((1.061_405_4_f32 * t - 1.453_152_1_f32) * t) + 1.421_413_8_f32) * t
        - 0.284_496_72_f32)
        * t
        + 0.254_829_6_f32)
        * t;
    let y = 1.0_f32 - poly * (-ax * ax).exp();
    sign * y
}

fn read_conv1d_int8(
    r: &mut BinReader<'_>,
    c_out: usize,
    c_in: usize,
    kernel: usize,
    dilation: usize,
) -> Result<Conv1dLayer, String> {
    let scales = r.read_f32_vec(c_out)?;
    let q_raw = r.read_exact(c_out * c_in * kernel)?;
    let bias = r.read_f32_vec(c_out)?;

    // 从导出时的 [c_out, c_in, kernel] 重排并反量化为 [kernel, c_out, c_in]
    let mut weights = vec![0.0_f32; kernel * c_out * c_in];
    for oc in 0..c_out {
        let s = scales[oc];
        for ic in 0..c_in {
            for k in 0..kernel {
                let q = q_raw[(oc * c_in + ic) * kernel + k] as i8;
                weights[(k * c_out + oc) * c_in + ic] = (q as f32) * s;
            }
        }
    }

    let padding = (kernel - 1) * dilation / 2;
    Ok(Conv1dLayer {
        c_out,
        c_in,
        kernel,
        dilation,
        padding,
        weights,
        bias,
    })
}

fn read_layer_norm(r: &mut BinReader<'_>, channels: usize) -> Result<LayerNorm, String> {
    let weight = r.read_f32_vec(channels)?;
    let bias = r.read_f32_vec(channels)?;
    Ok(LayerNorm { weight, bias })
}

struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_exact(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.pos + n > self.data.len() {
            return Err(format!(
                "模型文件提前截断（需要 {n} 字节，仅剩 {} 字节）",
                self.remaining()
            ));
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        let b = self.read_exact(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_f32_vec(&mut self, count: usize) -> Result<Vec<f32>, String> {
        let raw = self.read_exact(count * 4)?;
        let mut out = Vec::with_capacity(count);
        for &chunk in raw.as_chunks::<4>().0 {
            out.push(f32::from_le_bytes(chunk));
        }
        Ok(out)
    }
}

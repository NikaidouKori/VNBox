mod viterbi;

use std::path::Path;

use serde::Serialize;

use crate::vn_model::{VnModelEngine, shared_vn_model};
use viterbi::{bioes_tags_to_spans, viterbi_decode_bioes};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedTitle {
    pub title: String,
    pub confidence: f64,
}

#[derive(Clone, Default)]
pub struct NameExtractorState;

impl NameExtractorState {
    pub fn extract(
        &self,
        resource_dir: Option<&Path>,
        raw_name: &str,
    ) -> Result<ExtractedTitle, String> {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            return Ok(ExtractedTitle::fallback(""));
        }

        let engine = shared_vn_model(resource_dir)?;
        infer_title(&engine, trimmed)
    }
}

impl ExtractedTitle {
    /// 模型未识别出标题时原样返回输入，置信度为 0。
    fn fallback(raw_text: &str) -> Self {
        Self {
            title: raw_text.to_string(),
            confidence: 0.0,
        }
    }
}

fn infer_title(engine: &VnModelEngine, raw_text: &str) -> Result<ExtractedTitle, String> {
    let (char_spans, valid_logits) = engine.infer_title_char_logits(raw_text);
    if valid_logits.is_empty() {
        return Ok(ExtractedTitle::fallback(raw_text));
    }

    let (tags, probs) = viterbi_decode_bioes(&valid_logits, 0.0);
    let mut spans = bioes_tags_to_spans(&tags, &probs);
    if spans.is_empty() {
        let (relaxed_tags, _) = viterbi_decode_bioes(&valid_logits, 1.25);
        spans = bioes_tags_to_spans(&relaxed_tags, &probs);
    }

    let mut pieces: Vec<String> = Vec::with_capacity(spans.len());
    let mut conf_sum = 0.0_f64;

    for span in &spans {
        let mut b_start = char_spans[span.start_tok].byte_start;
        let mut b_end = char_spans[span.end_tok - 1].byte_end.min(raw_text.len());

        if let Some(slice) = raw_text.get(b_start..b_end) {
            let lead_ws = slice.len() - slice.trim_start().len();
            let trail_ws = slice.len() - slice.trim_end().len();
            b_start += lead_ws;
            b_end = b_end.saturating_sub(trail_ws);
        }

        b_end = trim_glued_boundary_sep(raw_text, b_start, b_end);

        if let Some(raw_piece) = raw_text.get(b_start..b_end) {
            let normalized = normalize_span_separators(raw_piece);
            if !normalized.is_empty() {
                pieces.push(normalized);
                conf_sum += span.confidence;
            }
        }
    }

    if pieces.is_empty() {
        return Ok(ExtractedTitle::fallback(raw_text));
    }

    let joined = collapse_spaces(&pieces.join(" "));
    let avg_conf = ((conf_sum / (pieces.len() as f64)) * 10_000.0).round() / 10_000.0;
    Ok(ExtractedTitle {
        title: joined,
        confidence: avg_conf,
    })
}

/// 处理 SentencePiece 子词偶发将末尾数字与后续扩展名分隔符粘连在同一词元的情况（如 `EXTRA1.EXE` 中的 `1.`）。
fn trim_glued_boundary_sep(raw_text: &str, b_start: usize, b_end: usize) -> usize {
    if b_end <= b_start {
        return b_end;
    }
    let Some(span_str) = raw_text.get(b_start..b_end) else {
        return b_end;
    };
    let rest = raw_text.get(b_end..).unwrap_or("");
    if rest.is_empty() {
        return b_end;
    }

    let rest_lower = rest.to_ascii_lowercase();
    if span_str.ends_with('.') {
        let is_ext_or_ver = [
            "exe", "7z", "zip", "rar", "iso", "tar", "part", "chs", "cht", "cn", "jp", "en", "v1",
            "v2", "ver", "patch",
        ]
        .iter()
        .any(|p| rest_lower.starts_with(p));
        if is_ext_or_ver {
            return b_end - 1;
        }
    } else if let Some(inner) = span_str.strip_suffix('-') {
        let is_lang_or_arch = [
            "chs", "cht", "cn", "zh", "jp", "en", "x64", "x86", "64", "32", "v1", "v2",
        ]
        .iter()
        .any(|p| rest_lower.starts_with(p));
        if is_lang_or_arch && !inner.contains('-') {
            return b_end - 1;
        }
    }

    b_end
}

/// 仅对模型预测跨度内部的下划线/Scene 点号词间连接符做还原（如 `sanoba_witch` -> `sanoba witch`）。
fn normalize_span_separators(piece: &str) -> String {
    let mut t = piece.trim_matches(['_', ' ', '\t']).to_string();
    if t.is_empty() {
        return t;
    }

    // 剥离模型跨度外侧偶发紧邻的不对称包裹符
    for (left, right) in [
        ('[', ']'),
        ('【', '】'),
        ('(', ')'),
        ('（', '）'),
        ('《', '》'),
        ('「', '」'),
        ('『', '』'),
    ] {
        if let Some(inner) = t.strip_prefix(left).and_then(|s| s.strip_suffix(right))
            && !inner.is_empty()
            && inner.chars().filter(|&c| c == left).count()
                == inner.chars().filter(|&c| c == right).count()
        {
            t = inner.trim().to_string();
        }
    }

    if t.contains('_') && !t.contains(' ') {
        let parts: Vec<&str> = t.split('_').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 2 {
            t = parts.join(" ");
        }
    }

    if t.contains('.') && !t.contains(' ') && !is_dotted_abbreviation(&t) {
        let dot_parts: Vec<&str> = t.split('.').collect();
        let valid_scene_dots = dot_parts.len() >= 2
            && dot_parts.iter().all(|p| !p.is_empty())
            && dot_parts.iter().filter(|p| p.len() >= 2).count() >= 2
            && dot_parts.iter().all(|p| {
                p.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(
                            c,
                            '\'' | '~'
                                | ','
                                | ':'
                                | ';'
                                | '!'
                                | '?'
                                | '&'
                                | '*'
                                | '['
                                | ']'
                                | '('
                                | ')'
                                | '-'
                        )
                })
            });
        if valid_scene_dots {
            t = dot_parts.join(" ");
        }
    }

    collapse_spaces(&t)
}

fn is_dotted_abbreviation(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    for prefix in [
        "vol.", "ep.", "ch.", "ver.", "no.", "mr.", "mrs.", "ms.", "dr.", "st.", "vs.",
    ] {
        if lower.starts_with(prefix) {
            return true;
        }
    }
    // 例如 D.C.II / D.C.4 / E.G.O
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 3 && parts[0].len() == 1 && parts[1].len() == 1
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_multilingual_vn_titles_with_byte_tcn() {
        let state = NameExtractorState;
        let cases = [
            (
                "[240329][ゆずソフト] 天使☆騒々 RE-BOOT! [DL版+予約特典].part01.rar",
                "天使☆騒々 RE-BOOT!",
            ),
            (
                "【心愿屋汉化组】苍之彼方的四重奏 EXTRA2 [简体中文硬盘版][V1.02]",
                "苍之彼方的四重奏 EXTRA2",
            ),
            ("千恋＊万花完整汉化硬盘版.7z", "千恋＊万花"),
            ("sanoba_witch_cn.exe", "sanoba witch"),
            ("SenrenBanka_chs_v1.1.exe", "SenrenBanka"),
            (
                "Steins.Gate.Elite.v1.0.Multi4-chronos.iso",
                "Steins Gate Elite",
            ),
        ];

        for (input, expected) in cases {
            let out = state
                .extract(None, input)
                .expect("Byte-TCN inference should succeed");
            assert_eq!(out.title, expected, "input: {input}");
            assert!(
                out.confidence > 0.5,
                "confidence should be > 0.5 for {input}"
            );
        }
    }
}

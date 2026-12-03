use crate::vn_model::NUM_TOKEN_LABELS as NUM_LABELS;

pub const O_ID: usize = 0;
pub const B_ID: usize = 1;
pub const I_ID: usize = 2;
pub const E_ID: usize = 3;
pub const S_ID: usize = 4;

const NEG_INF: f64 = f64::NEG_INFINITY;

const START_MASK: [f64; NUM_LABELS] = [0.0, 0.0, NEG_INF, NEG_INF, 0.0];
const END_MASK: [f64; NUM_LABELS] = [0.0, NEG_INF, NEG_INF, 0.0, 0.0];

const TRANS_MASK: [[f64; NUM_LABELS]; NUM_LABELS] = [
    // From O -> O, B, S
    [0.0, 0.0, NEG_INF, NEG_INF, 0.0],
    // From B -> I, E
    [NEG_INF, NEG_INF, 0.0, 0.0, NEG_INF],
    // From I -> I, E
    [NEG_INF, NEG_INF, 0.0, 0.0, NEG_INF],
    // From E -> O, B, S
    [0.0, 0.0, NEG_INF, NEG_INF, 0.0],
    // From S -> O, B, S
    [0.0, 0.0, NEG_INF, NEG_INF, 0.0],
];

#[derive(Debug, Clone, Copy)]
pub struct TokenSpan {
    pub start_tok: usize,
    pub end_tok: usize,
    pub confidence: f64,
}

fn log_softmax_row(row: &[f32; NUM_LABELS]) -> [f64; NUM_LABELS] {
    let sanitized = row.map(|v| if v.is_finite() { f64::from(v) } else { 0.0 });
    let max_val = sanitized.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut shifted = [0.0_f64; NUM_LABELS];
    let mut sum_exp = 0.0_f64;
    for (i, &val) in sanitized.iter().enumerate() {
        let s = val - max_val;
        shifted[i] = s;
        sum_exp += s.exp();
    }
    let log_z = sum_exp.ln();
    for s in &mut shifted {
        *s -= log_z;
    }
    shifted
}

/// 在 BIOES 状态转移约束下对 `[seq_len][5]` logits 执行 Viterbi 最优路径解码。
pub fn viterbi_decode_bioes(
    rows: &[[f32; NUM_LABELS]],
    non_o_bias: f64,
) -> (Vec<usize>, Vec<[f64; NUM_LABELS]>) {
    let seq_len = rows.len();
    if seq_len == 0 {
        return (Vec::new(), Vec::new());
    }

    let mut probs = Vec::with_capacity(seq_len);
    let mut dp = vec![[NEG_INF; NUM_LABELS]; seq_len];
    let mut backptr = vec![[0usize; NUM_LABELS]; seq_len];

    let first_lp = log_softmax_row(&rows[0]);
    probs.push(first_lp.map(f64::exp));
    for c in 0..NUM_LABELS {
        let bias = if c == O_ID { 0.0 } else { non_o_bias };
        dp[0][c] = START_MASK[c] + first_lp[c] + bias;
    }

    for t in 1..seq_len {
        let lp = log_softmax_row(&rows[t]);
        probs.push(lp.map(f64::exp));
        for curr in 0..NUM_LABELS {
            let mut best_score = NEG_INF;
            let mut best_prev = 0usize;
            for prev in 0..NUM_LABELS {
                let candidate = dp[t - 1][prev] + TRANS_MASK[prev][curr];
                if candidate > best_score {
                    best_score = candidate;
                    best_prev = prev;
                }
            }
            let bias = if curr == O_ID { 0.0 } else { non_o_bias };
            dp[t][curr] = best_score + lp[curr] + bias;
            backptr[t][curr] = best_prev;
        }
    }

    let mut best_last = 0usize;
    let mut best_final = NEG_INF;
    for (c, &score) in dp[seq_len - 1].iter().enumerate() {
        let total = score + END_MASK[c];
        if total > best_final {
            best_final = total;
            best_last = c;
        }
    }

    let mut tags = vec![0usize; seq_len];
    tags[seq_len - 1] = best_last;
    for t in (1..seq_len).rev() {
        tags[t - 1] = backptr[t][tags[t]];
    }

    (tags, probs)
}

/// 将合法的 BIOES 标签序列合并为半开区间 `[start_tok, end_tok)` 及平均置信度。
pub fn bioes_tags_to_spans(tags: &[usize], probs: &[[f64; NUM_LABELS]]) -> Vec<TokenSpan> {
    let mut spans = Vec::new();
    let n = tags.len().min(probs.len());
    let mut i = 0;

    while i < n {
        match tags[i] {
            S_ID => {
                spans.push(TokenSpan {
                    start_tok: i,
                    end_tok: i + 1,
                    confidence: probs[i][S_ID],
                });
                i += 1;
            }
            B_ID => {
                let mut j = i + 1;
                while j < n && tags[j] == I_ID {
                    j += 1;
                }
                let end_tok = if j < n && tags[j] == E_ID { j + 1 } else { j };
                let sum_conf: f64 = (i..end_tok).map(|k| probs[k][tags[k]]).sum();
                let count = (end_tok - i) as f64;
                spans.push(TokenSpan {
                    start_tok: i,
                    end_tok,
                    confidence: sum_conf / count,
                });
                i = end_tok;
            }
            _ => {
                i += 1;
            }
        }
    }

    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_bioes_constraints_and_handles_non_finite_logits() {
        // 即使第 0 个 token 对 I/E 给出极大 logit，也不得违反 BIOES 起始与终止约束
        let rows = [
            [-5.0, 2.0, 50.0, 50.0, -5.0],
            [-5.0, -5.0, 3.0, -5.0, -5.0],
            [-5.0, -5.0, -5.0, 4.0, -5.0],
        ];
        let (tags, probs) = viterbi_decode_bioes(&rows, 0.0);
        assert_eq!(tags, [B_ID, I_ID, E_ID]);
        let spans = bioes_tags_to_spans(&tags, &probs);
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].start_tok, spans[0].end_tok), (0, 3));

        // 单 token 只能以 O 或 S 结束，不能落入孤立 B
        let single = [[-1.0, 10.0, 10.0, 10.0, 2.0]];
        let (single_tags, _) = viterbi_decode_bioes(&single, 0.0);
        assert_eq!(single_tags, [S_ID]);

        // 含 NaN / Inf 的异常模型输出不产生 NaN 概率
        let weird = [[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0, 0.0]];
        let (w_tags, w_probs) = viterbi_decode_bioes(&weird, 0.0);
        assert_eq!(w_tags.len(), 1);
        assert!(w_probs[0].iter().all(|p| p.is_finite()));
    }
}

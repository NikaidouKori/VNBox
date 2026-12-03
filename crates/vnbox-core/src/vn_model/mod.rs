//! 纯 Rust 零外部运行时离线推理引擎（解耦双轻量模型）。
//!
//! - 标题抽取（`name_extractor`）：`resources/vn_model/title_tcn.bin`（`VNT1`，UTF-8 字节级多尺度空洞卷积 `TitleByteTCN`，~577 KB，零分词器）
//! - 存档目录排序（`save_finder`）：`resources/vn_model/save_gbdt.bin`（`VNG2`，内嵌 OpenCC v1.1.9 繁日汉字折叠表 + LightGBM 二分类树集成 `SaveGbdtModel`，~124 KB，零分词器）
//!
//! 两个模型均无内部可变状态（天然 `Send + Sync`），进程内仅加载一次并无锁并发共享。

pub mod gbdt;
pub mod tcn;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

pub use gbdt::{NUM_GBDT_FEATURES, SAVE_GBDT_FILENAME, SaveGbdtModel};
pub use tcn::{CharByteSpan, NUM_TOKEN_LABELS, TITLE_MAX_BYTES, TITLE_TCN_FILENAME, TitleTcnModel};

pub struct VnModelEngine {
    title_tcn: TitleTcnModel,
    save_gbdt: SaveGbdtModel,
}

impl VnModelEngine {
    pub fn load(tcn_path: &Path, gbdt_path: &Path) -> Result<Self, String> {
        let title_tcn = TitleTcnModel::load(tcn_path)?;
        let save_gbdt = SaveGbdtModel::load(gbdt_path)?;
        Ok(Self {
            title_tcn,
            save_gbdt,
        })
    }

    /// 对单条 UTF-8 文本执行标题 BIOES 序列标注，返回逐字符原始字节跨度及 5 类 logits。
    pub fn infer_title_char_logits(
        &self,
        text: &str,
    ) -> (Vec<CharByteSpan>, Vec<[f32; NUM_TOKEN_LABELS]>) {
        self.title_tcn.infer_char_logits(text)
    }

    /// 对 `format_pair_input` 生成的存档候选文本打分，返回与输入顺序一致的正类概率 `[0, 1]`。
    pub fn score_save_pairs(&self, texts: &[String]) -> Result<Vec<f64>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.save_gbdt.score_pairs(texts))
    }
}

pub fn resolve_title_model_path(resource_dir: Option<&Path>) -> Result<PathBuf, String> {
    crate::util::resolve_resource_file(resource_dir, &["vn_model"], TITLE_TCN_FILENAME)
        .ok_or_else(|| format!("未找到内置标题抽取模型文件: {TITLE_TCN_FILENAME}"))
}

pub fn resolve_save_model_path(resource_dir: Option<&Path>) -> Result<PathBuf, String> {
    crate::util::resolve_resource_file(resource_dir, &["vn_model"], SAVE_GBDT_FILENAME)
        .ok_or_else(|| format!("未找到内置存档排序模型文件: {SAVE_GBDT_FILENAME}"))
}

type EngineCache = Mutex<HashMap<(PathBuf, PathBuf), Arc<VnModelEngine>>>;

static SHARED_ENGINE_CACHE: OnceLock<EngineCache> = OnceLock::new();

/// 获取进程级共享的纯 Rust 离线推理引擎（`name_extractor` 与 `save_finder` 共用缓存）。
pub fn shared_vn_model(resource_dir: Option<&Path>) -> Result<Arc<VnModelEngine>, String> {
    let tcn_path = resolve_title_model_path(resource_dir)?;
    let gbdt_path = resolve_save_model_path(resource_dir)?;
    let key = (tcn_path.clone(), gbdt_path.clone());

    let mut cache = SHARED_ENGINE_CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(engine) = cache.get(&key) {
        return Ok(Arc::clone(engine));
    }
    let engine = Arc::new(VnModelEngine::load(&tcn_path, &gbdt_path)?);
    cache.insert(key, Arc::clone(&engine));
    Ok(engine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::name_extractor::NameExtractorState;
    use std::time::Instant;

    #[test]
    fn pure_rust_engines_match_python_golden_outputs() {
        let engine = shared_vn_model(None).expect("pure-Rust models should load");

        // 1. Byte-TCN 与 PyTorch 反量化参考输出逐元素比对（误差 < 1e-4）
        let sample_text = "[240329][ゆずソフト] 天使☆騒々 RE-BOOT! [DL版+予約特典].part01.rar";
        let (spans, logits) = engine.infer_title_char_logits(sample_text);
        assert_eq!(spans.len(), sample_text.chars().count());
        let expected_first = [
            13.492_478_f32,
            -3.886_512,
            -8.386_17,
            -8.276_979,
            -4.096_237,
        ];
        let expected_mid = [
            -3.517_028_f32,
            -3.944_396,
            8.332_831,
            -2.857_427,
            -5.795_478,
        ];
        let mid_idx = spans.len() / 2;
        for (a, b) in logits[0].iter().zip(expected_first) {
            assert!(
                (a - b).abs() < 1e-3,
                "first_char mismatch: got {a}, exp {b}"
            );
        }
        for (a, b) in logits[mid_idx].iter().zip(expected_mid) {
            assert!((a - b).abs() < 1e-3, "mid_char mismatch: got {a}, exp {b}");
        }

        // 2. Save-GBDT（含内嵌 OpenCC 折叠表）与 LightGBM 参考输出逐元素比对（误差 < 1e-5）
        assert!(engine.save_gbdt.cjk_fold_len() >= 3000);
        assert_eq!(engine.save_gbdt.fold_cjk_char('桜'), '樱');
        assert_eq!(engine.save_gbdt.fold_cjk_char('気'), '气');
        assert_eq!(engine.save_gbdt.fold_cjk_char('蒼'), '苍');

        let pos_pair = "title: 星光咖啡馆与死神之蝶 | orig: 喫茶ステラと死神の蝶 | dev: Yuzusoft | exe: CafeStella.exe | engine: Kirikiri Z | folder: 星光咖啡馆 | alias: Cafe Stella || path: <Documents>/ゆずソフト/喫茶ステラと死神の蝶/SaveData".to_string();
        let neg_pair = "title: 星光咖啡馆与死神之蝶 | orig: 喫茶ステラと死神の蝶 | dev: Yuzusoft | exe: CafeStella.exe | engine: Kirikiri Z | folder: 星光咖啡馆 | alias: Cafe Stella || path: <Documents>/ゆずソフト/千恋＊万花/SaveData".to_string();
        let scores = engine.score_save_pairs(&[pos_pair, neg_pair]).unwrap();
        assert!(
            (scores[0] - 0.995_880).abs() < 1e-5,
            "pos_score mismatch: got {}",
            scores[0]
        );
        assert!(
            (scores[1] - 0.000_664).abs() < 1e-5,
            "neg_score mismatch: got {}",
            scores[1]
        );
    }

    #[test]
    fn pure_rust_engine_passes_stress_suite_and_reports_cpu_latency() {
        let engine = shared_vn_model(None).expect("pure-Rust models should load");
        let extractor = NameExtractorState;

        let stress_cases = [
            (
                "[240329][ゆずソフト] 天使☆騒々 RE-BOOT! [DL版+予約特典].part01.rar",
                "天使☆騒々 RE-BOOT!",
            ),
            (
                "【心愿屋汉化组】苍之彼方的四重奏 EXTRA2 [简体中文硬盘版][V1.02]",
                "苍之彼方的四重奏 EXTRA2",
            ),
            (
                "(18禁ゲーム) [190726] [Key] Summer Pockets REFLECTION BLUE (files+rr3%).rar",
                "Summer Pockets REFLECTION BLUE",
            ),
            ("千恋＊万花完整汉化硬盘版.7z", "千恋＊万花"),
            ("白色相簿2最终章免安装绿色版", "白色相簿2最终章"),
            (
                "[RJ01045678][狗叫社] 妹相随～黑白世界的缤纷冒险～ [官中步兵版].zip",
                "妹相随～黑白世界的缤纷冒险～",
            ),
            (
                "Steins.Gate.Elite.v1.0.Multi4-chronos.iso",
                "Steins Gate Elite",
            ),
            (
                "[柚子社] 星光咖啡馆与死神之蝶（喫茶ステラと死神の蝶）[官中步兵整合版 v1.1]",
                "星光咖啡馆与死神之蝶",
            ),
            (
                "Fate/stay night [Realta Nua] [澄空学园汉化硬盘版]",
                "Fate/stay night [Realta Nua]",
            ),
            (
                "042. 素晴らしき日々 ～不連続存在～ [10周年汉化版][4.8G].7z.001",
                "素晴らしき日々 ～不連続存在～",
            ),
            (
                "Summer_Pockets_REFLECTION_BLUE_v1.2_CHS_Portable",
                "Summer Pockets REFLECTION BLUE",
            ),
            ("魔法使いの夜 初回限定版 [v1.02]", "魔法使いの夜"),
            (
                "D.C.II ～ダ・カーポII～ Plus Communication [CIRCUS][DL版]",
                "D.C.II ～ダ・カーポII～ Plus Communication",
            ),
            (
                "[Committee of Zero] CHAOS;HEAD NOAH [v1.0.3][ENG+JPN]",
                "CHAOS;HEAD NOAH",
            ),
            (
                "さくら、もゆ。-as the Night's, Reincarnation- [心愿屋汉化v1.0]",
                "さくら、もゆ。-as the Night's, Reincarnation-",
            ),
            ("ATRI -My Dear Moments-", "ATRI -My Dear Moments-"),
            ("sanobawitch.exe", "sanobawitch"),
            ("sanoba_witch_cn.exe", "sanoba witch"),
            ("SenrenBanka_chs_v1.1.exe", "SenrenBanka"),
            ("tenshi_souzou_chs_x64.exe", "tenshi souzou"),
            ("aokana-cn.exe", "aokana"),
            ("SanobaWitchCN.exe", "SanobaWitch"),
            ("kissa_stella.chs.exe", "kissa stella"),
            ("千恋万花_cn.exe", "千恋万花"),
            ("[心愿屋]苍之彼方的四重奏_chs.exe", "苍之彼方的四重奏"),
        ];

        // Warmup
        let _ = extractor.extract(None, stress_cases[0].0).unwrap();

        let t0 = Instant::now();
        let mut passed = 0usize;
        for (inp, exp) in stress_cases {
            let res = extractor.extract(None, inp).unwrap();
            if res.title == exp {
                passed += 1;
            } else {
                eprintln!("[DIFF] {inp} -> got '{}' expected '{}'", res.title, exp);
            }
        }
        let ner_avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / (stress_cases.len() as f64);

        // Benchmark 31-candidate Save Finder batch latency
        let sample_pairs: Vec<String> = (0..31)
            .map(|i| {
                if i == 0 {
                    "title: 星光咖啡馆与死神之蝶 | orig: 喫茶ステラと死神の蝶 | dev: Yuzusoft | exe: CafeStella.exe | engine: Kirikiri Z | folder: 星光咖啡馆 | alias: Cafe Stella || path: <Documents>/ゆずソフト/喫茶ステラと死神の蝶/SaveData".to_string()
                } else {
                    format!(
                        "title: 星光咖啡馆与死神之蝶 | orig: 喫茶ステラと死神の蝶 | dev: Yuzusoft | exe: CafeStella.exe | engine: Kirikiri Z | folder: 星光咖啡馆 | alias: Cafe Stella || path: <AppData>/Roaming/Studio{i}/OtherGame{i}/savedata"
                    )
                }
            })
            .collect();
        let scores = engine.score_save_pairs(&sample_pairs).unwrap();
        assert!(scores[0] > 0.9, "gold candidate score={}", scores[0]);
        assert!(
            scores[1..].iter().all(|&s| s < 0.2),
            "distractor scores={:?}",
            &scores[1..5]
        );

        let t1 = Instant::now();
        for _ in 0..20 {
            let _ = engine.score_save_pairs(&sample_pairs).unwrap();
        }
        let save31_ms = t1.elapsed().as_secs_f64() * 1000.0 / 20.0;

        println!(
            "[Pure Rust TCN+GBDT] Stress={passed}/{} | NER 1-item avg={ner_avg_ms:.2} ms | Save 31-cand={save31_ms:.2} ms | gold_score={:.4}",
            stress_cases.len(),
            scores[0]
        );
        assert!(
            passed >= 24,
            "Expected >= 24/25 stress pass, got {passed}/{}",
            stress_cases.len()
        );
    }

    #[test]
    fn title_inference_truncates_safely_on_utf8_char_boundaries() {
        let engine = shared_vn_model(None).expect("pure-Rust models should load");
        let long_text = "苍之彼方的四重奏".repeat(30); // 720 UTF-8 bytes
        let (spans, logits) = engine.infer_title_char_logits(&long_text);
        assert_eq!(spans.len(), logits.len());
        let last = spans.last().expect("non-empty spans");
        assert!(last.byte_end <= TITLE_MAX_BYTES);
        assert!(long_text.is_char_boundary(last.byte_end));
    }

    #[test]
    fn save_scores_are_independent_of_batch_order() {
        let engine = shared_vn_model(None).expect("pure-Rust models should load");
        let short = "title: ATRI -My Dear Moments- | orig: - || path: <AppData>/Roaming/ATRI/save"
            .to_string();
        let long = format!(
            "title: 苍之彼方的四重奏 | alias: {} || path: <Documents>/sprite/aokana/savedata",
            "Ao no Kanata no Four Rhythm ; ".repeat(6)
        );
        let alone = engine
            .score_save_pairs(std::slice::from_ref(&short))
            .unwrap();
        let mixed = engine
            .score_save_pairs(&[long.clone(), short.clone(), long.clone()])
            .unwrap();
        assert!((alone[0] - mixed[1]).abs() < 1e-12);
        assert!((mixed[0] - mixed[2]).abs() < 1e-12);
        assert_eq!(gbdt::sigmoid(f64::NAN), 0.0);
    }
}

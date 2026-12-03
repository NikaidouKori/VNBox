pub mod blacklist;
pub mod scanner;

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::vn_model::shared_vn_model;
use blacklist::BlacklistMatcher;
use scanner::{
    GameScanContext, RawDirCandidate, enrich_context_from_disk_exe, scan_candidate_directories,
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveDirCandidate {
    pub path: String,
    pub normalized_path: String,
    pub location_label: String,
    pub score: f64,
    pub model_score: f64,
    pub file_count: u32,
    pub total_size_bytes: u64,
    pub modified_at: Option<i64>,
    pub matched_after_play: bool,
    pub reason: String,
}

#[derive(Clone, Default)]
pub struct SaveFinderState {
    blacklist: Arc<Mutex<Option<Arc<BlacklistMatcher>>>>,
}

fn norm_slashes(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    let mut out = String::with_capacity(replaced.len());
    let mut prev_slash = false;
    for ch in replaced.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
            }
            prev_slash = true;
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out.trim_end_matches('/').to_string()
}

/// 与 Python `game_save_finder.py::normalize_candidate_dir` 严格保持一致。
pub fn normalize_candidate_dir(candidate_dir: &str, install_dir: &str) -> String {
    let cand = norm_slashes(candidate_dir);
    let inst = norm_slashes(install_dir);
    let cand_segs: Vec<&str> = cand.split('/').collect();

    if !inst.is_empty() {
        let inst_segs: Vec<&str> = inst.split('/').collect();
        if cand_segs.len() >= inst_segs.len()
            && cand_segs
                .iter()
                .zip(&inst_segs)
                .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
        {
            if cand_segs.len() == inst_segs.len() {
                return "<install_dir>".to_string();
            }
            return format!("<install_dir>/{}", cand_segs[inst_segs.len()..].join("/"));
        }
    }

    if cand_segs.len() >= 4
        && cand_segs[0].len() == 2
        && cand_segs[0].as_bytes()[0].is_ascii_alphabetic()
        && cand_segs[0].as_bytes()[1] == b':'
        && cand_segs[1].eq_ignore_ascii_case("users")
    {
        let user_seg = cand_segs[2];
        let rest = &cand_segs[3..];
        let join_tail = |prefix: &str, consumed: usize| -> String {
            if rest.len() == consumed {
                prefix.to_string()
            } else {
                format!("{prefix}/{}", rest[consumed..].join("/"))
            }
        };

        if user_seg.eq_ignore_ascii_case("public") && rest[0].eq_ignore_ascii_case("documents") {
            return join_tail("<PublicDocuments>", 1);
        }
        if rest[0].eq_ignore_ascii_case("appdata") && rest.len() >= 2 {
            if rest[1].eq_ignore_ascii_case("roaming") {
                return join_tail("<AppData>/Roaming", 2);
            }
            if rest[1].eq_ignore_ascii_case("locallow") {
                return join_tail("<AppData>/LocalLow", 2);
            }
            if rest[1].eq_ignore_ascii_case("local") {
                return join_tail("<AppData>/Local", 2);
            }
        }
        if rest[0].eq_ignore_ascii_case("saved games") {
            return join_tail("<SavedGames>", 1);
        }
        if rest[0].eq_ignore_ascii_case("documents") {
            return join_tail("<Documents>", 1);
        }
    }

    if let Some(pos) = cand_segs
        .windows(2)
        .position(|w| w[0].eq_ignore_ascii_case("steam") && w[1].eq_ignore_ascii_case("userdata"))
        && pos + 2 < cand_segs.len()
    {
        return format!("<SteamUserdata>/{}", cand_segs[pos + 2..].join("/"));
    }

    cand
}

/// 与 Python `game_save_finder.py::format_pair_input` 严格保持一致。
pub fn format_pair_input(ctx: &GameScanContext, normalized_cand: &str) -> String {
    let inst_norm = norm_slashes(&ctx.install_dir);
    let folder_leaf = inst_norm
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("-");
    let exe_leaf_owned = norm_slashes(&ctx.exe_rel_path);
    let exe_leaf = if exe_leaf_owned.is_empty() {
        "-"
    } else {
        exe_leaf_owned.as_str()
    };
    let title = if ctx.title.trim().is_empty() {
        "-"
    } else {
        ctx.title.trim()
    };
    let orig = ctx
        .original_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("-");
    let dev = ctx
        .developer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("-");
    let eng = ctx
        .engine
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("-");

    let mut uniq_aliases: Vec<&str> = Vec::new();
    for a in &ctx.aliases {
        let trimmed = a.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case(title)
            || trimmed.eq_ignore_ascii_case(orig)
        {
            continue;
        }
        if !uniq_aliases.contains(&trimmed) {
            uniq_aliases.push(trimmed);
            if uniq_aliases.len() >= 3 {
                break;
            }
        }
    }
    let alias_str = if uniq_aliases.is_empty() {
        "-".to_string()
    } else {
        uniq_aliases.join(" ; ")
    };

    format!(
        "title: {title} | orig: {orig} | dev: {dev} | exe: {exe_leaf} | engine: {eng} | folder: {folder_leaf} | alias: {alias_str} || path: {normalized_cand}"
    )
}

impl SaveFinderState {
    pub fn get_or_init_blacklist(
        &self,
        resource_dir: Option<&Path>,
    ) -> Result<Arc<BlacklistMatcher>, String> {
        {
            let guard = self
                .blacklist
                .lock()
                .map_err(|_| "黑名单状态锁已损坏".to_string())?;
            if let Some(ref cached) = *guard {
                return Ok(Arc::clone(cached));
            }
        }
        let loaded = Arc::new(blacklist::load(resource_dir)?);
        let mut guard = self
            .blacklist
            .lock()
            .map_err(|_| "黑名单状态锁已损坏".to_string())?;
        *guard = Some(Arc::clone(&loaded));
        Ok(loaded)
    }

    pub fn scan_and_rank(
        &self,
        resource_dir: Option<&Path>,
        raw_ctx: &GameScanContext,
        blacklist: &BlacklistMatcher,
        limit: usize,
    ) -> Result<Vec<SaveDirCandidate>, String> {
        let mut enriched_ctx = raw_ctx.clone();
        enrich_context_from_disk_exe(&mut enriched_ctx);
        let ctx = &enriched_ctx;

        let raw_candidates = scan_candidate_directories(ctx, blacklist);
        if raw_candidates.is_empty() {
            return Ok(Vec::new());
        }

        let norm_paths: Vec<String> = raw_candidates
            .iter()
            .map(|c| normalize_candidate_dir(&c.path.to_string_lossy(), &ctx.install_dir))
            .collect();
        let pairs: Vec<String> = norm_paths
            .iter()
            .map(|np| format_pair_input(ctx, np))
            .collect();

        let engine = shared_vn_model(resource_dir)?;
        let model_scores = engine.score_save_pairs(&pairs)?;

        let mut results: Vec<SaveDirCandidate> = raw_candidates
            .into_iter()
            .zip(norm_paths)
            .zip(model_scores)
            .map(|((raw, norm_path), m_score)| build_scored_candidate(ctx, raw, norm_path, m_score))
            .filter(|c| c.score >= 0.08)
            .collect();

        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.modified_at.cmp(&a.modified_at))
        });
        results.truncate(limit.max(1));
        Ok(results)
    }
}

fn build_scored_candidate(
    ctx: &GameScanContext,
    raw: RawDirCandidate,
    normalized_path: String,
    model_score: f64,
) -> SaveDirCandidate {
    let matched_after_play = match (ctx.last_played_at, raw.modified_at) {
        (Some(played), Some(mtime)) if played > 0 => mtime >= played.saturating_sub(120),
        _ => false,
    };

    // 融合模型语义分与文件系统确定性特征
    let mut final_score = model_score * 0.85;
    if raw.from_unity_app_info {
        final_score = final_score.max(0.92) + 0.06;
    }
    if matched_after_play {
        final_score += 0.12;
    }
    if raw.has_save_file_hint {
        final_score += 0.05;
    }
    final_score = final_score.clamp(0.0, 0.999);

    let reason = if raw.from_unity_app_info {
        "Unity app.info 精确指向".to_string()
    } else if matched_after_play {
        "最近游玩期间有文件写入".to_string()
    } else if normalized_path.starts_with("<install_dir>/") {
        "游戏目录内存档文件夹".to_string()
    } else if raw.lexical_overlap {
        "匹配游戏标题 / 社团名目录".to_string()
    } else {
        "系统用户目录候选".to_string()
    };

    SaveDirCandidate {
        path: raw.path.to_string_lossy().into_owned(),
        normalized_path,
        location_label: raw.location_label.to_string(),
        score: (final_score * 10_000.0).round() / 10_000.0,
        model_score: (model_score * 10_000.0).round() / 10_000.0,
        file_count: raw.file_count,
        total_size_bytes: raw.total_size_bytes,
        modified_at: raw.modified_at,
        matched_after_play,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::generate_id;
    use std::fs;

    #[test]
    fn normalizes_install_and_windows_user_paths() {
        assert_eq!(
            normalize_candidate_dir(r"D:\Galgame\千恋万花\savedata", r"D:\Galgame\千恋万花"),
            "<install_dir>/savedata"
        );
        assert_eq!(
            normalize_candidate_dir(r"D:\Galgame\千恋万花", r"D:\Galgame\千恋万花\"),
            "<install_dir>"
        );
        assert_eq!(
            normalize_candidate_dir(
                r"C:\Users\kori\Documents\ゆずソフト\千恋＊万花\SaveData",
                r"D:\Galgame\千恋万花"
            ),
            "<Documents>/ゆずソフト/千恋＊万花/SaveData"
        );
        assert_eq!(
            normalize_candidate_dir(
                r"C:\Users\kori\AppData\Roaming\RenPy\CafeStella-123",
                r"D:\Galgame\Stella"
            ),
            "<AppData>/Roaming/RenPy/CafeStella-123"
        );
    }

    #[test]
    fn winapp2_zst_rules_and_wildcard_pruning_work() {
        let matcher = blacklist::load(None).unwrap();
        assert!(matcher.rule_count() > 8500);

        let dummy = Path::new("C:\\nonexistent");
        let protected = vec!["senrenbanka".to_string(), "ゆずソフト".to_string()];

        assert!(matcher.is_blacklisted("<appdata>/roaming", "Code/User", dummy, &protected));
        assert!(matcher.is_blacklisted(
            "<appdata>/local",
            "DiscordApp/Packages/SquirrelTemp",
            dummy,
            &protected
        ));
        assert!(!matcher.is_blacklisted(
            "<appdata>/roaming",
            "ゆずソフト/千恋＊万花",
            dummy,
            &protected
        ));
    }

    #[test]
    fn gbdt_engine_ranks_install_savedata_above_distractors() {
        let temp_base = std::env::temp_dir().join(format!("vnbox-sf-{}", generate_id("test")));
        let save_sub = temp_base.join("savedata");
        let ui_sub = temp_base.join("image").join("saveload_ui");
        fs::create_dir_all(&save_sub).unwrap();
        fs::create_dir_all(&ui_sub).unwrap();
        fs::write(save_sub.join("data001.ksd"), b"save-payload").unwrap();
        fs::write(ui_sub.join("skin.dat"), b"ui-payload").unwrap();

        let state = SaveFinderState::default();
        let bl = state.get_or_init_blacklist(None).unwrap();
        let ctx = GameScanContext {
            title: "千恋＊万花".to_string(),
            original_title: Some("千恋＊万花".to_string()),
            developer: Some("ゆずソフト".to_string()),
            install_dir: temp_base.to_string_lossy().into_owned(),
            exe_rel_path: "SenrenBanka.exe".to_string(),
            engine: Some("Kirikiri Z".to_string()),
            aliases: vec!["Senren＊Banka".to_string()],
            last_played_at: None,
        };

        let ranked = state.scan_and_rank(None, &ctx, &bl, 5).unwrap();
        assert!(!ranked.is_empty());
        assert_eq!(ranked[0].normalized_path, "<install_dir>/savedata");
        assert!(ranked[0].score > 0.85);

        let _ = fs::remove_dir_all(&temp_base);
    }

    #[test]
    fn enriches_generic_game_exe_from_pe_version_resource() {
        let temp_root = std::env::temp_dir().join(format!("vnbox-pe-{}", generate_id("game")));
        let generic_install = temp_root.join("game");
        fs::create_dir_all(&generic_install).unwrap();

        // 将真实 PE 可执行文件复制并重命名为通用的 `Game.exe`
        let src_exe = crate::util::resolve_resource_file(None, &["7z"], "7z.exe")
            .expect("bundled 7z.exe should exist");
        fs::copy(&src_exe, generic_install.join("Game.exe")).unwrap();

        let mut ctx = GameScanContext {
            title: "game".to_string(),
            original_title: None,
            developer: None,
            install_dir: generic_install.to_string_lossy().into_owned(),
            exe_rel_path: "Game.exe".to_string(),
            engine: None,
            aliases: Vec::new(),
            last_played_at: None,
        };
        enrich_context_from_disk_exe(&mut ctx);

        assert!(ctx.title.starts_with("7-Zip"));
        assert!(
            ctx.developer
                .as_deref()
                .is_some_and(|d| d.contains("Igor Pavlov"))
        );
        assert_eq!(ctx.exe_rel_path, "7z.exe");
        assert!(ctx.aliases.iter().any(|a| a.contains("7-Zip")));

        let _ = fs::remove_dir_all(&temp_root);
    }
}

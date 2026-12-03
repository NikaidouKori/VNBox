//! 纯 Rust LightGBM 二分类梯度提升树（`SaveGbdtModel`）特征提取与推理实现。
//!
//! 权重格式 `VNG2` 由 `model/vn_model/scripts/train_save_gbdt.py` 导出：
//! - 内嵌由 OpenCC v1.1.9 官方词典生成的有序繁/日汉字折叠表，Python 训练与 Rust 推理共享单一数据源
//! - 体积约 125 KB（LZMA2 约 53 KB），零分词器、零外部运行时
//! - 全部字符串归一化（NFKC + 假名转罗马字 + OpenCC 繁日汉字折叠）、路径结构与多字段模糊匹配
//!   与 Python 训练脚本逐项 1:1 对齐，支持毫秒内完成整组候选目录打分。

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use unicode_normalization::UnicodeNormalization;

pub const SAVE_GBDT_FILENAME: &str = "save_gbdt.bin";
pub const NUM_GBDT_FEATURES: usize = 74;

const MAGIC: &[u8; 4] = b"VNG2";

struct InternalNode {
    feature: u16,
    default_left: bool,
    left_child: i32,
    right_child: i32,
    threshold: f64,
}

struct Tree {
    nodes: Vec<InternalNode>,
    leaves: Vec<f64>,
}

pub struct SaveGbdtModel {
    num_features: usize,
    /// 按源字符码点升序排列的 OpenCC 繁/日汉字折叠表（二分查找）。
    cjk_fold: Vec<(char, char)>,
    trees: Vec<Tree>,
}

impl SaveGbdtModel {
    pub fn load(path: &Path) -> Result<Self, String> {
        let data = fs::read(path)
            .map_err(|e| format!("读取存档排序模型失败 ({}): {e}", path.display()))?;
        Self::from_bytes(&data)
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        let mut r = BinReader::new(data);
        let magic = r.read_exact(4)?;
        if magic != MAGIC {
            return Err("存档排序模型文件头无效（期望 VNG2）".to_string());
        }
        let version = r.read_u32()?;
        if version != 1 {
            return Err(format!("不支持的 VNG2 模型版本: {version}"));
        }
        let num_features = r.read_u32()? as usize;
        let num_trees = r.read_u32()? as usize;
        let num_cjk_folds = r.read_u32()? as usize;
        if num_features != NUM_GBDT_FEATURES {
            return Err(format!(
                "VNG2 特征维度不匹配: 模型为 {num_features}，运行时期望 {NUM_GBDT_FEATURES}"
            ));
        }

        let mut cjk_fold = Vec::with_capacity(num_cjk_folds);
        let mut prev_src = 0u32;
        for i in 0..num_cjk_folds {
            let src_cp = r.read_u32()?;
            let dst_cp = r.read_u32()?;
            if i > 0 && src_cp <= prev_src {
                return Err("VNG2 内嵌汉字折叠表未严格升序排列".to_string());
            }
            prev_src = src_cp;
            let src = char::from_u32(src_cp)
                .ok_or_else(|| format!("VNG2 汉字折叠表包含非法源码点: {src_cp:#x}"))?;
            let dst = char::from_u32(dst_cp)
                .ok_or_else(|| format!("VNG2 汉字折叠表包含非法目标码点: {dst_cp:#x}"))?;
            cjk_fold.push((src, dst));
        }

        let mut trees = Vec::with_capacity(num_trees);
        for _ in 0..num_trees {
            let n_int = r.read_u32()? as usize;
            let n_leaf = r.read_u32()? as usize;
            let mut nodes = Vec::with_capacity(n_int);
            for _ in 0..n_int {
                let feature = r.read_u16()?;
                let default_left = r.read_u8()? != 0;
                let _pad = r.read_u8()?;
                let left_child = r.read_i32()?;
                let right_child = r.read_i32()?;
                let threshold = r.read_f64()?;
                if usize::from(feature) >= num_features {
                    return Err(format!("VNG2 节点特征索引越界: {feature}"));
                }
                nodes.push(InternalNode {
                    feature,
                    default_left,
                    left_child,
                    right_child,
                    threshold,
                });
            }
            let mut leaves = Vec::with_capacity(n_leaf);
            for _ in 0..n_leaf {
                leaves.push(r.read_f64()?);
            }
            trees.push(Tree { nodes, leaves });
        }

        if r.remaining() != 0 {
            return Err(format!("VNG2 文件尾存在未解析字节: {}", r.remaining()));
        }

        Ok(Self {
            num_features,
            cjk_fold,
            trees,
        })
    }

    pub fn cjk_fold_len(&self) -> usize {
        self.cjk_fold.len()
    }

    pub fn fold_cjk_char(&self, ch: char) -> char {
        fold_cjk_char(&self.cjk_fold, ch)
    }

    pub fn score_pair(&self, pair_text: &str) -> f64 {
        let feats = extract_features_from_pair(pair_text, &self.cjk_fold);
        self.predict_features(&feats)
    }

    pub fn score_pairs(&self, texts: &[String]) -> Vec<f64> {
        texts.iter().map(|t| self.score_pair(t)).collect()
    }

    pub fn predict_features(&self, feats: &[f64; NUM_GBDT_FEATURES]) -> f64 {
        debug_assert_eq!(self.num_features, NUM_GBDT_FEATURES);
        let mut sum = 0.0_f64;
        for tree in &self.trees {
            if tree.nodes.is_empty() {
                sum += tree.leaves[0];
                continue;
            }
            let mut idx = 0_i32;
            while idx >= 0 {
                let node = &tree.nodes[idx as usize];
                let v = feats[node.feature as usize];
                idx = if v.is_nan() {
                    if node.default_left {
                        node.left_child
                    } else {
                        node.right_child
                    }
                } else if v <= node.threshold {
                    node.left_child
                } else {
                    node.right_child
                };
            }
            let leaf_idx = (-1 - idx) as usize;
            sum += tree.leaves[leaf_idx];
        }
        sigmoid(sum)
    }
}

pub fn sigmoid(x: f64) -> f64 {
    if x.is_nan() {
        return 0.0;
    }
    let clamped = x.clamp(-50.0, 50.0);
    1.0 / (1.0 + (-clamped).exp())
}

// ---------------------------------------------------------------------------
// 特征提取（与 model/vn_model/scripts/train_save_gbdt.py 1:1 严格对齐）
// ---------------------------------------------------------------------------

struct ParsedPair<'a> {
    title: &'a str,
    orig: &'a str,
    dev: &'a str,
    exe: &'a str,
    engine: &'a str,
    folder: &'a str,
    aliases: Vec<&'a str>,
    path: &'a str,
}

fn parse_pair_text(text: &str) -> ParsedPair<'_> {
    let (meta_part, path_part) = match text.split_once(" || path: ") {
        Some((m, p)) => (m, p.trim()),
        None => (text, ""),
    };

    let mut title = "-";
    let mut orig = "-";
    let mut dev = "-";
    let mut exe = "-";
    let mut engine = "-";
    let mut folder = "-";
    let mut alias_raw = "-";

    for seg in meta_part.split(" | ") {
        if let Some((k, v)) = seg.split_once(": ") {
            let v = v.trim();
            match k.trim() {
                "title" => title = v,
                "orig" => orig = v,
                "dev" => dev = v,
                "exe" => exe = v,
                "engine" => engine = v,
                "folder" => folder = v,
                "alias" => alias_raw = v,
                _ => {}
            }
        }
    }

    let aliases = if alias_raw == "-" {
        Vec::new()
    } else {
        alias_raw
            .split(" ; ")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    };

    ParsedPair {
        title,
        orig,
        dev,
        exe,
        engine,
        folder,
        aliases,
        path: path_part,
    }
}

pub fn extract_features_from_pair(
    text: &str,
    cjk_fold: &[(char, char)],
) -> [f64; NUM_GBDT_FEATURES] {
    let rec = parse_pair_text(text);
    let path = rec.path.replace('\\', "/");
    let path_low = path.to_lowercase();

    let is_install_root = bool_f(path_low == "<install_dir>");
    let in_install = bool_f(path_low.starts_with("<install_dir>/"));
    let in_roaming =
        bool_f(path_low.contains("<appdata>/roaming") || path_low.contains("appdata/roaming"));
    let in_locallow =
        bool_f(path_low.contains("<appdata>/locallow") || path_low.contains("appdata/locallow"));
    let in_local = bool_f(
        (path_low.contains("<appdata>/local") || path_low.contains("appdata/local"))
            && in_locallow == 0.0,
    );
    let in_docs = bool_f(path_low.contains("<documents>") || path_low.contains("/documents/"));
    let in_saved_games =
        bool_f(path_low.contains("<savedgames>") || path_low.contains("saved games"));
    let in_pub_docs =
        bool_f(path_low.contains("<publicdocuments>") || path_low.contains("public/documents"));
    let in_steam =
        bool_f(path_low.contains("<steamuserdata>") || path_low.contains("steam/userdata"));
    let in_renpy = bool_f(path_low.contains("/renpy/") || path_low.ends_with("/renpy"));

    let mut clean_segs: Vec<&str> = Vec::new();
    for (i, s) in path.split('/').filter(|s| !s.is_empty()).enumerate() {
        let sl = s.to_lowercase();
        if i <= 3 && (is_skip_root_prefix(&sl) || sl.ends_with(':')) {
            continue;
        }
        clean_segs.push(s);
    }

    let depth = clean_segs.len() as f64;
    let leaf_raw = clean_segs.last().copied().unwrap_or("");
    let leaf_low = leaf_raw.to_lowercase();
    let leaf_comp = norm_compact(leaf_raw, cjk_fold);
    let parent_raw = if clean_segs.len() >= 2 {
        clean_segs[clean_segs.len() - 2]
    } else {
        ""
    };
    let parent_comp = norm_compact(parent_raw, cjk_fold);

    let leaf_is_save = bool_f(is_save_leaf_kw(&leaf_comp) || leaf_low.contains("save"));
    let any_seg_save = bool_f(clean_segs.iter().any(|s| {
        let c = norm_compact(s, cjk_fold);
        is_save_leaf_kw(&c) || s.to_lowercase().contains("save")
    }));
    let leaf_is_nonsave = bool_f(is_nonsave_kw(&leaf_low) || is_nonsave_kw(&leaf_comp));
    let any_seg_nonsave = bool_f(clean_segs.iter().any(|s| {
        let sl = s.to_lowercase();
        is_nonsave_kw(&sl) || is_nonsave_kw(&norm_compact(s, cjk_fold))
    }));
    let has_ui_trap = bool_f(clean_segs.iter().any(|s| {
        let sl = s.to_lowercase();
        UI_TRAP_KWS.iter().any(|k| sl.contains(k))
    }));
    let has_os_noise = bool_f(clean_segs.iter().any(|s| {
        let sl = s.to_lowercase();
        is_os_noise_kw(&norm_compact(s, cjk_fold)) || is_os_noise_kw(&sl)
    }));
    let leaf_is_plain_data = bool_f(leaf_comp == "data");

    let mut p_segs_raw: Vec<String> = Vec::new();
    let mut p_segs_rom: Vec<String> = Vec::new();
    for &s in &clean_segs {
        let rc = norm_compact(s, cjk_fold);
        if !rc.is_empty() {
            p_segs_raw.push(rc);
            p_segs_rom.push(norm_romaji(s, cjk_fold));
        }
    }

    let (p_segs_game_raw, p_segs_game_rom) = if p_segs_raw.len() >= 2 {
        let filtered_raw: Vec<String> = p_segs_raw
            .iter()
            .filter(|s| !is_save_leaf_kw(s))
            .cloned()
            .collect();
        let filtered_rom: Vec<String> = p_segs_raw
            .iter()
            .zip(&p_segs_rom)
            .filter(|(s, _)| !is_save_leaf_kw(s))
            .map(|(_, sr)| sr.clone())
            .collect();
        if filtered_raw.is_empty() {
            (p_segs_raw.clone(), p_segs_rom.clone())
        } else {
            (filtered_raw, filtered_rom)
        }
    } else {
        (p_segs_raw.clone(), p_segs_rom.clone())
    };

    let mut match_segs_raw = p_segs_game_raw.clone();
    let mut match_segs_rom = p_segs_game_rom.clone();
    if p_segs_game_raw.len() > 1 {
        match_segs_raw.push(p_segs_game_raw.concat());
        match_segs_rom.push(p_segs_game_rom.concat());
    }

    let title_c = norm_compact(rec.title, cjk_fold);
    let title_r = norm_romaji(rec.title, cjk_fold);
    let orig_c = norm_compact(rec.orig, cjk_fold);
    let orig_r = norm_romaji(rec.orig, cjk_fold);
    let dev_c = norm_compact(rec.dev, cjk_fold);
    let dev_r = norm_romaji(rec.dev, cjk_fold);

    let exe_stem_raw = extract_exe_stem(rec.exe);
    let mut exe_c = norm_compact(exe_stem_raw, cjk_fold);
    let mut exe_r = norm_romaji(exe_stem_raw, cjk_fold);
    let exe_is_generic = bool_f(is_generic_exe_stem(&exe_c));
    if exe_is_generic > 0.5 {
        exe_c.clear();
        exe_r.clear();
    }
    let folder_c = norm_compact(rec.folder, cjk_fold);
    let folder_r = norm_romaji(rec.folder, cjk_fold);

    let t_sim = pair_str_sim(&title_c, &match_segs_raw, &title_r, &match_segs_rom);
    let o_sim = pair_str_sim(&orig_c, &match_segs_raw, &orig_r, &match_segs_rom);
    let d_sim = pair_str_sim(&dev_c, &match_segs_raw, &dev_r, &match_segs_rom);
    let e_sim = pair_str_sim(&exe_c, &match_segs_raw, &exe_r, &match_segs_rom);
    let f_sim = pair_str_sim(&folder_c, &match_segs_raw, &folder_r, &match_segs_rom);

    let mut a_sim = [0.0_f64; 4];
    for &al in &rec.aliases {
        let ac = norm_compact(al, cjk_fold);
        let ar = norm_romaji(al, cjk_fold);
        let s = pair_str_sim(&ac, &match_segs_raw, &ar, &match_segs_rom);
        if s[3] + s[2] > a_sim[3] + a_sim[2] {
            a_sim = s;
        }
    }

    let mut acronym_hit = 0.0_f64;
    for src in [rec.title, rec.orig, rec.folder]
        .into_iter()
        .chain(rec.aliases.iter().copied())
    {
        let ac = extract_acronym(src);
        if !ac.is_empty() && p_segs_game_raw.iter().any(|seg| seg == &ac) {
            acronym_hit = 1.0;
            break;
        }
    }

    let parent_raw_vec = if parent_comp.is_empty() {
        Vec::new()
    } else {
        vec![parent_comp]
    };
    let parent_rom_vec = if parent_raw.is_empty() {
        Vec::new()
    } else {
        vec![norm_romaji(parent_raw, cjk_fold)]
    };
    let dev_parent_sim = pair_str_sim(&dev_c, &parent_raw_vec, &dev_r, &parent_rom_vec)[3];

    let mut game_toks = norm_tokens(rec.title, cjk_fold);
    game_toks.extend(norm_tokens(rec.orig, cjk_fold));
    game_toks.extend(norm_tokens(exe_stem_raw, cjk_fold));
    game_toks.extend(norm_tokens(rec.folder, cjk_fold));
    for &al in &rec.aliases {
        game_toks.extend(norm_tokens(al, cjk_fold));
    }
    let mut path_toks: HashSet<String> = HashSet::new();
    for &s in &clean_segs {
        path_toks.extend(norm_tokens(s, cjk_fold));
    }
    let tok_dice = dice_sim(&game_toks, &path_toks);

    let title_sims = [t_sim, o_sim, e_sim, f_sim, a_sim];
    let max_exact = title_sims.iter().map(|x| x[0]).fold(0.0_f64, f64::max);
    let max_sub = title_sims.iter().map(|x| x[1]).fold(0.0_f64, f64::max);
    let max_lcs = title_sims.iter().map(|x| x[2]).fold(0.0_f64, f64::max);
    let max_dice = title_sims.iter().map(|x| x[3]).fold(0.0_f64, f64::max);
    let num_strong_match = title_sims
        .iter()
        .filter(|x| x[2] >= 0.65 || x[3] >= 0.55)
        .count() as f64;

    let dev_score = d_sim.iter().copied().fold(0.0_f64, f64::max);
    let title_score = [max_exact, max_sub, max_lcs, max_dice]
        .into_iter()
        .fold(0.0_f64, f64::max);
    let dev_only_trap = bool_f(dev_score >= 0.6 && title_score < 0.30);
    let dev_and_title = dev_score * title_score;
    let is_external = 1.0 - is_install_root.max(in_install);
    let ext_no_match = bool_f(is_external > 0.5 && title_score < 0.25 && dev_score < 0.4);

    let has_orig = bool_f(!orig_c.is_empty());
    let has_dev = bool_f(!dev_c.is_empty());
    let has_engine = bool_f(!rec.engine.is_empty() && rec.engine != "-");
    let has_alias = bool_f(!rec.aliases.is_empty());

    let eng_low = norm_compact(rec.engine, cjk_fold);

    let mut out = [0.0_f64; NUM_GBDT_FEATURES];
    let fixed: [f64; 61] = [
        is_install_root,
        in_install,
        in_roaming,
        in_local,
        in_locallow,
        in_docs,
        in_saved_games,
        in_pub_docs,
        in_steam,
        in_renpy,
        depth,
        leaf_is_save,
        any_seg_save,
        leaf_is_nonsave,
        any_seg_nonsave,
        has_ui_trap,
        has_os_noise,
        leaf_is_plain_data,
        is_external,
        t_sim[0],
        t_sim[1],
        t_sim[2],
        t_sim[3],
        o_sim[0],
        o_sim[1],
        o_sim[2],
        o_sim[3],
        d_sim[0],
        d_sim[1],
        d_sim[2],
        d_sim[3],
        e_sim[0],
        e_sim[1],
        e_sim[2],
        e_sim[3],
        f_sim[0],
        f_sim[1],
        f_sim[2],
        f_sim[3],
        a_sim[0],
        a_sim[1],
        a_sim[2],
        a_sim[3],
        dev_parent_sim,
        tok_dice,
        max_exact,
        max_sub,
        max_lcs,
        max_dice,
        num_strong_match,
        dev_score,
        title_score,
        dev_only_trap,
        dev_and_title,
        ext_no_match,
        exe_is_generic,
        acronym_hit,
        has_orig,
        has_dev,
        has_engine,
        has_alias,
    ];
    out[..61].copy_from_slice(&fixed);
    for (i, eng) in ENGINE_LIST.iter().enumerate() {
        out[61 + i] = bool_f(eng_low.contains(eng));
    }
    out
}

#[inline(always)]
fn bool_f(v: bool) -> f64 {
    if v { 1.0 } else { 0.0 }
}

fn extract_exe_stem(exe: &str) -> &str {
    if exe.is_empty() || exe == "-" {
        return "";
    }
    let leaf = exe.rsplit(['/', '\\']).next().unwrap_or(exe);
    if let Some((stem, _)) = leaf.rsplit_once('.')
        && !stem.is_empty()
    {
        return stem;
    }
    leaf
}

fn is_keep_char(ch: char) -> bool {
    let cp = ch as u32;
    (0x30..=0x39).contains(&cp)
        || (0x61..=0x7A).contains(&cp)
        || (0x3040..=0x309F).contains(&cp)
        || (0x30A0..=0x30FF).contains(&cp)
        || (0x4E00..=0x9FFF).contains(&cp)
}

#[inline]
fn fold_cjk_char(table: &[(char, char)], ch: char) -> char {
    match table.binary_search_by_key(&ch, |&(k, _)| k) {
        Ok(idx) => table[idx].1,
        Err(_) => ch,
    }
}

fn digraph_romaji(a: char, b: char) -> Option<&'static str> {
    Some(match (a, b) {
        ('き', 'ゃ') => "kya",
        ('き', 'ゅ') => "kyu",
        ('き', 'ょ') => "kyo",
        ('し', 'ゃ') => "sha",
        ('し', 'ゅ') => "shu",
        ('し', 'ょ') => "sho",
        ('ち', 'ゃ') => "cha",
        ('ち', 'ゅ') => "chu",
        ('ち', 'ょ') => "cho",
        ('に', 'ゃ') => "nya",
        ('に', 'ゅ') => "nyu",
        ('に', 'ょ') => "nyo",
        ('ひ', 'ゃ') => "hya",
        ('ひ', 'ゅ') => "hyu",
        ('ひ', 'ょ') => "hyo",
        ('み', 'ゃ') => "mya",
        ('み', 'ゅ') => "myu",
        ('み', 'ょ') => "myo",
        ('り', 'ゃ') => "rya",
        ('り', 'ゅ') => "ryu",
        ('り', 'ょ') => "ryo",
        ('ぎ', 'ゃ') => "gya",
        ('ぎ', 'ゅ') => "gyu",
        ('ぎ', 'ょ') => "gyo",
        ('じ', 'ゃ') => "ja",
        ('じ', 'ゅ') => "ju",
        ('じ', 'ょ') => "jo",
        ('び', 'ゃ') => "bya",
        ('び', 'ゅ') => "byu",
        ('び', 'ょ') => "byo",
        ('ぴ', 'ゃ') => "pya",
        ('ぴ', 'ゅ') => "pyu",
        ('ぴ', 'ょ') => "pyo",
        ('ふ', 'ぁ') => "fa",
        ('ふ', 'ぃ') => "fi",
        ('ふ', 'ぇ') => "fe",
        ('ふ', 'ぉ') => "fo",
        ('て', 'ぃ') => "ti",
        ('で', 'ぃ') => "di",
        ('う', 'ぃ') => "wi",
        ('う', 'ぇ') => "we",
        ('ゔ', 'ぁ') => "va",
        ('ゔ', 'ぃ') => "vi",
        ('ゔ', 'ぇ') => "ve",
        ('ゔ', 'ぉ') => "vo",
        ('し', 'ぇ') => "she",
        ('じ', 'ぇ') => "je",
        ('ち', 'ぇ') => "che",
        ('つ', 'ぁ') => "tsa",
        _ => return None,
    })
}

fn monograph_romaji(ch: char) -> Option<&'static str> {
    Some(match ch {
        'あ' | 'ぁ' => "a",
        'い' | 'ぃ' => "i",
        'う' | 'ぅ' => "u",
        'え' | 'ぇ' => "e",
        'お' | 'ぉ' => "o",
        'か' => "ka",
        'き' => "ki",
        'く' => "ku",
        'け' => "ke",
        'こ' => "ko",
        'さ' => "sa",
        'し' => "shi",
        'す' => "su",
        'せ' => "se",
        'そ' => "so",
        'た' => "ta",
        'ち' => "chi",
        'つ' => "tsu",
        'て' => "te",
        'と' => "to",
        'な' => "na",
        'に' => "ni",
        'ぬ' => "nu",
        'ね' => "ne",
        'の' => "no",
        'は' => "ha",
        'ひ' => "hi",
        'ふ' => "fu",
        'へ' => "he",
        'ほ' => "ho",
        'ま' => "ma",
        'み' => "mi",
        'む' => "mu",
        'め' => "me",
        'も' => "mo",
        'や' | 'ゃ' => "ya",
        'ゆ' | 'ゅ' => "yu",
        'よ' | 'ょ' => "yo",
        'ら' => "ra",
        'り' => "ri",
        'る' => "ru",
        'れ' => "re",
        'ろ' => "ro",
        'わ' => "wa",
        'ゐ' => "wi",
        'ゑ' => "we",
        'を' => "wo",
        'ん' => "n",
        'が' => "ga",
        'ぎ' => "gi",
        'ぐ' => "gu",
        'げ' => "ge",
        'ご' => "go",
        'ざ' => "za",
        'じ' | 'ぢ' => "ji",
        'ず' | 'づ' => "zu",
        'ぜ' => "ze",
        'ぞ' => "zo",
        'だ' => "da",
        'で' => "de",
        'ど' => "do",
        'ば' => "ba",
        'び' => "bi",
        'ぶ' => "bu",
        'べ' => "be",
        'ぼ' => "bo",
        'ぱ' => "pa",
        'ぴ' => "pi",
        'ぷ' => "pu",
        'ぺ' => "pe",
        'ぽ' => "po",
        'ゔ' => "vu",
        _ => return None,
    })
}

fn kana_to_romaji(s: &str) -> String {
    let hira: Vec<char> = s
        .chars()
        .map(|ch| {
            let cp = ch as u32;
            if (0x30A1..=0x30F6).contains(&cp) {
                char::from_u32(cp - 0x60).unwrap_or(ch)
            } else {
                ch
            }
        })
        .collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let n = hira.len();
    while i < n {
        let ch = hira[i];
        if ch == 'っ' && i + 1 < n {
            let nxt = if i + 2 < n {
                digraph_romaji(hira[i + 1], hira[i + 2]).or_else(|| monograph_romaji(hira[i + 1]))
            } else {
                monograph_romaji(hira[i + 1])
            };
            if let Some(rom) = nxt
                && let Some(first) = rom.chars().next()
            {
                out.push(first);
            }
            i += 1;
            continue;
        }
        if ch == 'ー' {
            if let Some(last) = out.chars().last() {
                out.push(last);
            }
            i += 1;
            continue;
        }
        if i + 1 < n
            && let Some(rom) = digraph_romaji(ch, hira[i + 1])
        {
            out.push_str(rom);
            i += 2;
            continue;
        }
        if let Some(rom) = monograph_romaji(ch) {
            out.push_str(rom);
        } else {
            out.push(ch);
        }
        i += 1;
    }
    out
}

fn norm_compact(s: &str, cjk_fold: &[(char, char)]) -> String {
    if s.is_empty() || s == "-" {
        return String::new();
    }
    let lowered = s.nfkc().collect::<String>().to_lowercase();
    lowered
        .chars()
        .map(|ch| fold_cjk_char(cjk_fold, ch))
        .filter(|&ch| is_keep_char(ch))
        .collect()
}

fn norm_romaji(s: &str, cjk_fold: &[(char, char)]) -> String {
    if s.is_empty() || s == "-" {
        return String::new();
    }
    let lowered: String = s
        .nfkc()
        .collect::<String>()
        .to_lowercase()
        .chars()
        .map(|ch| fold_cjk_char(cjk_fold, ch))
        .collect();
    let rom = kana_to_romaji(&lowered);
    rom.chars().filter(|&ch| is_keep_char(ch)).collect()
}

fn norm_tokens(s: &str, cjk_fold: &[(char, char)]) -> HashSet<String> {
    let mut toks = HashSet::new();
    if s.is_empty() || s == "-" {
        return toks;
    }
    let lowered = s.nfkc().collect::<String>().to_lowercase();
    let mut cur = String::new();
    let mut cur_kind = 0u8;
    for raw_ch in lowered.chars() {
        let ch = fold_cjk_char(cjk_fold, raw_ch);
        let cp = ch as u32;
        let kind = if (0x30..=0x39).contains(&cp) || (0x61..=0x7A).contains(&cp) {
            1
        } else if (0x3040..=0x30FF).contains(&cp) {
            2
        } else if (0x4E00..=0x9FFF).contains(&cp) {
            3
        } else {
            0
        };
        if kind != cur_kind {
            if !cur.is_empty() {
                toks.insert(std::mem::take(&mut cur));
            }
            cur_kind = kind;
        }
        if kind != 0 {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        toks.insert(cur);
    }
    toks
}

fn extract_acronym(s: &str) -> String {
    if s.is_empty() || s == "-" {
        return String::new();
    }
    let nfkc: String = s.nfkc().collect();
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in nfkc.chars() {
        if ch.is_ascii_alphanumeric() {
            if !cur.is_empty()
                && ch.is_ascii_uppercase()
                && cur.chars().last().is_some_and(|p| p.is_ascii_lowercase())
            {
                words.push(std::mem::take(&mut cur));
            }
            cur.push(ch);
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    if words.len() < 2 {
        return String::new();
    }
    words
        .into_iter()
        .filter_map(|w| w.chars().next().map(|c| c.to_ascii_lowercase()))
        .collect()
}

fn char_bigrams(s: &str) -> HashSet<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = HashSet::new();
    if chars.is_empty() {
        return out;
    }
    if chars.len() < 2 {
        out.insert(s.to_string());
        return out;
    }
    for w in chars.windows(2) {
        let mut bg = String::with_capacity(w[0].len_utf8() + w[1].len_utf8());
        bg.push(w[0]);
        bg.push(w[1]);
        out.insert(bg);
    }
    out
}

fn dice_sim(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    (2.0 * (inter as f64)) / ((a.len() + b.len()) as f64)
}

fn lcs_len(a: &str, b: &str) -> usize {
    let mut ac: Vec<char> = a.chars().collect();
    let mut bc: Vec<char> = b.chars().collect();
    if ac.is_empty() || bc.is_empty() {
        return 0;
    }
    if ac.len() > bc.len() {
        std::mem::swap(&mut ac, &mut bc);
    }
    ac.truncate(48);
    bc.truncate(96);
    if bc.windows(ac.len()).any(|w| w == ac.as_slice()) {
        return ac.len();
    }
    let mut prev = vec![0usize; bc.len() + 1];
    let mut curr = vec![0usize; bc.len() + 1];
    let mut best = 0usize;
    for &ca in &ac {
        curr.fill(0);
        for (j, &cb) in bc.iter().enumerate() {
            if ca == cb {
                let v = prev[j] + 1;
                curr[j + 1] = v;
                if v > best {
                    best = v;
                }
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    best
}

fn pair_str_sim(
    q_raw: &str,
    p_segs_raw: &[String],
    q_rom: &str,
    p_segs_rom: &[String],
) -> [f64; 4] {
    if q_raw.is_empty() || p_segs_raw.is_empty() {
        return [0.0; 4];
    }
    let q_bg = char_bigrams(q_raw);
    let q_rom_bg = if !q_rom.is_empty() && q_rom != q_raw {
        char_bigrams(q_rom)
    } else {
        q_bg.clone()
    };
    let q_raw_len = q_raw.chars().count();
    let q_rom_len = q_rom.chars().count();

    let mut best_exact = 0.0_f64;
    let mut best_sub = 0.0_f64;
    let mut best_lcs = 0.0_f64;
    let mut best_dice = 0.0_f64;

    for (seg, seg_r) in p_segs_raw.iter().zip(p_segs_rom) {
        if seg.is_empty() {
            continue;
        }
        if q_raw == seg || (!q_rom.is_empty() && !seg_r.is_empty() && q_rom == seg_r) {
            best_exact = 1.0;
        }
        let seg_len = seg.chars().count();
        if q_raw_len >= 2 && seg_len >= 2 && (seg.contains(q_raw) || q_raw.contains(seg.as_str())) {
            let r = (q_raw_len.min(seg_len) as f64) / (q_raw_len.max(seg_len) as f64);
            if r > best_sub {
                best_sub = r;
            }
        }
        let seg_r_len = seg_r.chars().count();
        if q_rom_len >= 3
            && seg_r_len >= 3
            && (seg_r.contains(q_rom) || q_rom.contains(seg_r.as_str()))
        {
            let r = (q_rom_len.min(seg_r_len) as f64) / (q_rom_len.max(seg_r_len) as f64);
            if r > best_sub {
                best_sub = r;
            }
        }
        let d1 = dice_sim(&q_bg, &char_bigrams(seg));
        let d2 = if seg_r != seg || q_rom != q_raw {
            dice_sim(&q_rom_bg, &char_bigrams(seg_r))
        } else {
            d1
        };
        let d = d1.max(d2);
        if d > best_dice {
            best_dice = d;
        }
        if d > 0.12 || q_raw_len.min(seg_len) <= 6 {
            let l1 = (lcs_len(q_raw, seg) as f64) / (q_raw_len.min(seg_len).max(1) as f64);
            let l2 = if !q_rom.is_empty() && !seg_r.is_empty() && (q_rom != q_raw || seg_r != seg) {
                (lcs_len(q_rom, seg_r) as f64) / (q_rom_len.min(seg_r_len).max(1) as f64)
            } else {
                l1
            };
            let l = l1.max(l2);
            if l > best_lcs {
                best_lcs = l;
            }
        }
    }

    [best_exact, best_sub, best_lcs, best_dice]
}

const UI_TRAP_KWS: &[&str] = &[
    "ui", "menu", "screen", "button", "gui", "saveload", "cache", "temp", "tmp",
];

const ENGINE_LIST: &[&str; 13] = &[
    "kirikiri",
    "renpy",
    "unity",
    "bgi",
    "artemis",
    "advhd",
    "rpgmaker",
    "siglus",
    "catsystem",
    "majiro",
    "yuris",
    "nscripter",
    "tyrano",
];

fn is_save_leaf_kw(s: &str) -> bool {
    matches!(
        s,
        "save"
            | "savedata"
            | "saves"
            | "saved"
            | "savedgames"
            | "userdata"
            | "user"
            | "profile"
            | "profiles"
            | "config"
            | "dat"
            | "slot"
            | "slots"
            | "record"
            | "records"
            | "system"
            | "sav"
            | "savefiles"
            | "savefile"
            | "mygames"
            | "renpy"
            | "bgi"
    )
}

fn is_nonsave_kw(s: &str) -> bool {
    matches!(
        s,
        "bgimage"
            | "fgimage"
            | "image"
            | "images"
            | "cg"
            | "stand"
            | "evimage"
            | "voice"
            | "bgm"
            | "se"
            | "sound"
            | "audio"
            | "pcm"
            | "ovk"
            | "g00"
            | "movie"
            | "movies"
            | "video"
            | "pack"
            | "packs"
            | "arc"
            | "scn"
            | "scenario"
            | "scripts"
            | "ks"
            | "plugin"
            | "plugins"
            | "dll"
            | "bin"
            | "lib"
            | "monobleedingedge"
            | "cache"
            | "gpucache"
            | "shadercache"
            | "logs"
            | "crashdumps"
            | "screenshots"
            | "redist"
            | "tl"
            | "www"
            | "img"
            | "pictures"
            | "js"
            | "gui"
            | "button"
            | "ui"
            | "saveload_ui"
            | "save_menu"
            | "save_screen"
            | "config_menu"
    )
}

fn is_os_noise_kw(s: &str) -> bool {
    matches!(
        s,
        "discord"
            | "workspacestorage"
            | "mozilla"
            | "firefox"
            | "teams"
            | "nvidia"
            | "glcache"
            | "localstorage"
            | "mypictures"
            | "microsoft"
            | "google"
            | "chrome"
            | "krkr_extract_tmp"
            | "temp"
    )
}

fn is_generic_exe_stem(s: &str) -> bool {
    matches!(
        s,
        "game"
            | "start"
            | "launch"
            | "launcher"
            | "main"
            | "play"
            | "vn"
            | "app"
            | "siglusengine"
            | "bgi"
            | "ethornell"
            | "advhd"
            | "krkr"
            | "kirikiri"
    )
}

fn is_skip_root_prefix(s: &str) -> bool {
    matches!(
        s,
        "<install_dir>"
            | "<appdata>"
            | "<documents>"
            | "<savedgames>"
            | "<publicdocuments>"
            | "<steamuserdata>"
            | "roaming"
            | "local"
            | "locallow"
            | "users"
            | "c:"
            | "d:"
            | "appdata"
            | "documents"
            | "saved games"
            | "my games"
            | "gamingpc"
            | "user"
            | "kori"
    )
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
                "VNG1 文件提前截断（需要 {n} 字节，仅剩 {} 字节）",
                self.remaining()
            ));
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.read_exact(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, String> {
        let b = self.read_exact(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        let b = self.read_exact(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32, String> {
        let b = self.read_exact(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_f64(&mut self) -> Result<f64, String> {
        let b = self.read_exact(8)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

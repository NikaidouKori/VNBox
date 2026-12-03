//! 启发式补丁根目录识别。
//!
//! 压缩包 / 文件夹补丁常被说明文档、版本目录或「游戏目录名」包裹，且可能只针对游戏的某个子目录。
//! 本模块把暂存区中的每个目录视为「候选补丁根」，结合游戏目录推断若干「挂载点」（补丁根映射到的游戏目录），
//! 再对每组（候选根, 挂载点）按以下特征逐文件打分并取最高分方案：
//!
//! - 同名同路径：映射后的文件在游戏中已存在（覆盖原文件），命中游戏主程序额外加分；
//! - 同目录结构：文件落入游戏中已存在的子目录或其后代目录；候选目录名与游戏目录名一致；
//! - 目录感知后缀与引擎约定：后缀在对应目录或引擎（Ren'Py / Kirikiri / Artemis / Unreal / BGI 等）中匹配，
//!   识别代理劫持 DLL（`version.dll`、`winmm.dll` 等）、汉化启动器、`root.pfs.001` 编号封包与 `BepInEx` 等框架；
//! - 同名异位与主程序目录：结合文件唯一度加权推断挂载点，支持后缀专属目录（如 `.rpa` → `game`）；
//! - 补丁命名：`patch*.xp3`、`*_chs.pak`、`*_P.pak`、`adult.ypf` 等常见补丁封包词元命名；
//! - 封顶无关目录扣分与防误裁切：常见新资源目录（如 `fonts/*.ttf`、`voice/*.ogg`）不误扣分，
//!   避免子目录方案借丢弃兄弟目录反超真实补丁根；说明文档（含纯说明子目录）不参与评分且导入时剔除。
//!
//! 若最佳方案缺乏足够证据、存在得分接近的方案、包含相互独立的平行补丁变体（即使文件数量不同），
//! 或最佳方案仅通过丢弃同对齐兄弟文件胜出，则标记为不确定，交由用户选择。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use super::{VNBOX_DIR_NAME, is_junk_name, rel_key};

/// 游戏目录索引条目上限，防止误选超大目录时扫描过久。
const MAX_GAME_ENTRIES: usize = 300_000;
const MAX_PATCH_FILES: usize = 100_000;
const MAX_CANDIDATE_DEPTH: usize = 6;
const MAX_MOUNTS: usize = 5;
const MAX_NAME_HITS: usize = 32;
const MAX_CANDIDATES: usize = 6;
const MAX_SAMPLES: usize = 4;
/// 次优候选得分达到最佳方案该比例时视为不确定。
const AMBIGUITY_RATIO: f64 = 0.75;
/// 最佳方案没有任何覆盖命中且得分低于该值时视为证据不足。
const MIN_CONFIDENT_SCORE: f64 = 5.0;

const W_OVERWRITE: f64 = 10.0;
const W_MAIN_EXE: f64 = 10.0;
const W_PATCH_SIBLING: f64 = 8.0;
const W_HOOK_FILE: f64 = 6.0;
const W_PATCHED_EXE: f64 = 6.0;
const W_MOD_FRAMEWORK: f64 = 6.0;
const W_PATCH_NAME: f64 = 5.0;
const W_ROOT_NAME: f64 = 5.0;
const W_SUBDIR_SAME_EXT: f64 = 3.0;
const W_SUBDIR: f64 = 1.5;
const W_ANCESTOR_SAME_EXT: f64 = 1.5;
const W_ANCESTOR_ASSET: f64 = 0.5;
const W_ANCESTOR_OTHER: f64 = 0.1;
const W_ROOT_SAME_EXT: f64 = 0.5;
const W_ROOT_GLOBAL_EXT: f64 = 0.1;
const P_MISPLACED: f64 = -0.5;
const P_UNRELATED: f64 = -1.0;
const P_UNRELATED_DIR_CAP: f64 = -2.0;
const P_WRAPPER_DIR: f64 = -1.5;
const P_DEPTH: f64 = 0.25;
const P_MOUNT: f64 = 0.1;

const DOC_EXTENSIONS: [&str; 12] = [
    "txt", "md", "nfo", "url", "htm", "html", "pdf", "lnk", "rtf", "doc", "docx", "website",
];
const DOC_EXACT_NAMES: [&str; 4] = ["readme", "license", "copying", "changelog"];
const DOC_KEYWORDS: [&str; 11] = [
    "readme", "manual", "help", "faq", "guide", "说明", "必读", "攻略", "官网", "发布", "论坛",
];
const DOC_DIR_NAMES: [&str; 11] = [
    "readme",
    "doc",
    "docs",
    "manual",
    "说明",
    "使用说明",
    "汉化说明",
    "补丁说明",
    "安装说明",
    "必读",
    "说明文档",
];

const PATCH_CJK_KEYWORDS: [&str; 9] = [
    "汉化", "中文", "简体", "繁体", "繁體", "补丁", "修正", "去码", "步兵",
];
const PATCH_TOKENS: [&str; 19] = [
    "patch", "update", "append", "chs", "cht", "cn", "sc", "tc", "zh", "zhs", "zht", "schinese",
    "tchinese", "r18", "18x", "adult", "uncensor", "decensor", "dlc",
];

/// Windows 视觉小说汉化 / 插件常用的目录级劫持代理 DLL 与引导配置。
const HOOK_FILES: [&str; 26] = [
    "version.dll",
    "winmm.dll",
    "dinput8.dll",
    "dsound.dll",
    "ddraw.dll",
    "d3d8.dll",
    "d3d9.dll",
    "d3d11.dll",
    "d3d12.dll",
    "dxgi.dll",
    "msimg32.dll",
    "winhttp.dll",
    "xinput1_3.dll",
    "xinput1_4.dll",
    "xinput9_1_0.dll",
    "dwmapi.dll",
    "uxtheme.dll",
    "usp10.dll",
    "lpk.dll",
    "dbghelp.dll",
    "iphlpapi.dll",
    "wtsapi32.dll",
    "hid.dll",
    "oleacc.dll",
    "doorstop_config.ini",
    ".doorstop_version",
];

/// 独立安装包、运行库或外部转区工具命名特征（不应识别为游戏汉化启动器）。
const STANDALONE_EXE_KEYWORDS: [&str; 15] = [
    "setup",
    "install",
    "unins",
    "vcredist",
    "vc_redist",
    "dxsetup",
    "directx",
    "dotnet",
    "leproc",
    "legui",
    "leinstaller",
    "ntlea",
    "7z",
    "安装",
    "卸载",
];

/// 补丁新增子目录中常见的合法游戏资源后缀（如字体、语音、视频、插件与脚本）。
const COMMON_PATCH_ASSET_EXTS: [&str; 38] = [
    "ttf", "otf", "ttc", "woff", "woff2", "fnt", "ogg", "wav", "mp3", "opus", "flac", "m4a", "wma",
    "sli", "mp4", "webm", "ogv", "avi", "wmv", "omv", "png", "bmp", "tga", "dds", "webp", "dll",
    "asi", "tpm", "pyd", "ini", "cfg", "json", "toml", "xml", "yaml", "csv", "lua", "tjs",
];

/// 常见归档封包后缀，用于判断顺序编号补丁封包（如 `data01001.arc`）。
const ARCHIVE_PACK_EXTS: [&str; 18] = [
    "xp3", "pfs", "arc", "ypf", "int", "afa", "ald", "pak", "utoc", "ucas", "rpa", "cpk", "pck",
    "bin", "dat", "vfs", "npk", "paz",
];

const RENPY_EXTS: [&str; 6] = ["rpa", "rpy", "rpyc", "rpyb", "rpym", "rpymc"];
const MOD_FRAMEWORKS: [&str; 2] = ["bepinex", "melonloader"];

fn parent_of(key: &str) -> &str {
    key.rfind('/').map_or("", |i| &key[..i])
}

fn name_of(key: &str) -> &str {
    key.rfind('/').map_or(key, |i| &key[i + 1..])
}

fn stem_of(name: &str) -> &str {
    name.rfind('.')
        .filter(|&i| i > 0)
        .map_or(name, |i| &name[..i])
}

fn ext_of(name: &str) -> Option<&str> {
    name.rfind('.').filter(|&i| i > 0).map(|i| &name[i + 1..])
}

fn top_segment_of(key: &str) -> &str {
    key.find('/').map_or(key, |i| &key[..i])
}

fn depth_of(key: &str) -> usize {
    if key.is_empty() {
        0
    } else {
        key.matches('/').count() + 1
    }
}

/// 去掉相对路径的前 `n` 段。
fn strip_segments(path: &str, n: usize) -> &str {
    if n == 0 {
        return path;
    }
    path.match_indices('/')
        .nth(n - 1)
        .map_or("", |(i, _)| &path[i + 1..])
}

fn join_key(base: &str, rel: &str) -> String {
    match (base.is_empty(), rel.is_empty()) {
        (true, _) => rel.to_string(),
        (_, true) => base.to_string(),
        _ => format!("{base}/{rel}"),
    }
}

/// 若 `desc` 等于 `ancestor` 或位于其下，返回相对子路径（相等时为空串）。
fn sub_rel<'a>(ancestor: &str, desc: &'a str) -> Option<&'a str> {
    if ancestor == desc {
        Some("")
    } else if ancestor.is_empty() {
        Some(desc)
    } else {
        desc.strip_prefix(ancestor)
            .and_then(|rest| rest.strip_prefix('/'))
    }
}

/// 提取形如 `root.pfs.001` 的基础文件名 `root.pfs`（末尾为 1~4 位纯数字扩展名）。
fn dotted_base(name: &str) -> Option<&str> {
    let (base, ext) = name.rsplit_once('.')?;
    (!ext.is_empty()
        && ext.len() <= 4
        && ext.bytes().all(|b| b.is_ascii_digit())
        && ext_of(base).is_some())
    .then_some(base)
}

/// 提取顺序编号文件的前缀与后缀：`data01001.arc` → `("data", "arc")`。
fn numbered_pack_key(name: &str) -> Option<(&str, &str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    if !ARCHIVE_PACK_EXTS.contains(&ext) {
        return None;
    }
    let alpha = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    (alpha.len() < stem.len() && alpha.len() >= 3).then_some((alpha, ext))
}

/// 常见补丁封包词元命名：`patch*.xp3`、`update2.pak`、`data_chs.arc`、`*_P.pak`、`adult.ypf` 等。
fn is_patch_name(name: &str, ext: Option<&str>) -> bool {
    let stem = stem_of(name);
    if stem.starts_with("patch") || stem.starts_with("update") || stem.starts_with("append") {
        return true;
    }
    if PATCH_CJK_KEYWORDS.iter().any(|k| stem.contains(k)) {
        return true;
    }
    if matches!(ext, Some("pak" | "utoc" | "ucas"))
        && (stem.ends_with("_p") || stem.ends_with("-p"))
    {
        return true;
    }
    stem.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| {
            let alpha = tok.trim_end_matches(|c: char| c.is_ascii_digit());
            PATCH_TOKENS.contains(&tok) || matches!(alpha, "patch" | "update" | "append")
        })
}

fn is_hook_file(name: &str) -> bool {
    HOOK_FILES.contains(&name)
}

fn is_standalone_exe(stem: &str) -> bool {
    STANDALONE_EXE_KEYWORDS.iter().any(|k| stem.contains(k))
}

fn is_wrapper_dir_name(name: &str) -> bool {
    name.contains("补丁")
        || name.contains("汉化组")
        || (name.starts_with('[') && name.contains(']'))
}

fn is_doc_dir_name(name: &str) -> bool {
    DOC_DIR_NAMES.contains(&name)
}

#[derive(Deserialize)]
struct OverlayManifestStub {
    #[serde(default)]
    files: HashMap<String, OverlayEntryStub>,
}

#[derive(Deserialize)]
struct OverlayEntryStub {
    path: String,
    backup: Option<String>,
}

/// 读取 `_vnbox/patches/overlay.json` 中由 VNBox 生成的 `.bak` 备份文件路径，避免二次导入时污染索引。
fn load_overlay_backups(install_dir: &Path) -> HashSet<String> {
    let manifest_path = install_dir
        .join(VNBOX_DIR_NAME)
        .join("patches")
        .join("overlay.json");
    let Ok(bytes) = fs::read(manifest_path) else {
        return HashSet::new();
    };
    let Ok(manifest) = serde_json::from_slice::<OverlayManifestStub>(&bytes) else {
        return HashSet::new();
    };
    manifest
        .files
        .into_values()
        .filter_map(|entry| {
            let backup = entry.backup?;
            let normalized = entry.path.replace('\\', "/");
            Some(join_key(parent_of(&normalized), &backup).to_lowercase())
        })
        .collect()
}

/// 游戏安装目录的文件索引（键均为小写、`/` 分隔的相对路径）。
#[derive(Debug, Default)]
pub struct GameIndex {
    files: HashSet<String>,
    /// 小写相对目录 → 原始大小写。
    dirs: HashMap<String, String>,
    /// 小写文件名 → 所在的全部相对路径。
    names: HashMap<String, Vec<String>>,
    /// 小写目录名 → 所在的全部相对目录。
    dir_names: HashMap<String, Vec<String>>,
    exts: HashSet<String>,
    /// 小写相对目录（含根目录 `""`）→ 该目录下直接出现的后缀集合。
    dir_exts: HashMap<String, HashSet<String>>,
    /// 后缀 → `(小写相对目录 → 文件数量)`，用于推断某类封包的专属目录。
    ext_dirs: HashMap<String, HashMap<String, usize>>,
    /// `(小写目录, 编号前缀, 后缀)`：用于识别同目录顺序编号封包。
    numbered_packs: HashSet<(String, String, String)>,
    /// `(编号前缀, 后缀)` → 所在目录列表：用于为松散编号封包推断挂载点。
    numbered_pack_dirs: HashMap<(String, String), Vec<String>>,
    root_name: String,
    main_exe: Option<String>,
    exe_dir: String,
    main_exe_stem: Option<String>,
    is_renpy: bool,
    has_kirikiri: bool,
}

impl GameIndex {
    /// 扫描游戏安装目录（跳过 `_vnbox`、目录链接与叠层备份文件）；`main_exe` 为相对安装目录的主程序路径。
    pub fn scan(install_dir: &Path, main_exe: Option<&str>) -> Self {
        let main_exe = main_exe
            .map(|exe| exe.replace('\\', "/").trim_matches('/').to_lowercase())
            .filter(|exe| !exe.is_empty());
        let exe_dir = main_exe.as_deref().map_or("", parent_of).to_string();
        let main_exe_stem = main_exe
            .as_deref()
            .map(|exe| stem_of(name_of(exe)).to_string())
            .filter(|s| !s.is_empty());
        let overlay_backups = load_overlay_backups(install_dir);

        let mut index = Self {
            root_name: install_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default(),
            main_exe,
            exe_dir,
            main_exe_stem,
            ..Self::default()
        };
        let walker = WalkDir::new(install_dir)
            .min_depth(1)
            .into_iter()
            .filter_entry(|e| {
                !(e.depth() == 1 && e.file_name().eq_ignore_ascii_case(VNBOX_DIR_NAME))
            });
        for entry in walker.flatten().take(MAX_GAME_ENTRIES) {
            let Some(rel) = rel_key(install_dir, entry.path()) else {
                continue;
            };
            let key = rel.to_lowercase();
            if entry.file_type().is_dir() {
                index
                    .dir_names
                    .entry(name_of(&key).to_string())
                    .or_default()
                    .push(key.clone());
                index.dirs.insert(key, rel);
            } else if entry.file_type().is_file() {
                if overlay_backups.contains(&key) {
                    continue;
                }
                let parent = parent_of(&key).to_string();
                let name = name_of(&key).to_string();
                if let Some(ext) = ext_of(&name) {
                    let ext_owned = ext.to_string();
                    index.exts.insert(ext_owned.clone());
                    index
                        .dir_exts
                        .entry(parent.clone())
                        .or_default()
                        .insert(ext_owned.clone());
                    *index
                        .ext_dirs
                        .entry(ext_owned)
                        .or_default()
                        .entry(parent.clone())
                        .or_default() += 1;
                }
                if let Some((prefix, ext)) = numbered_pack_key(&name) {
                    let key_pair = (prefix.to_string(), ext.to_string());
                    if index.numbered_packs.insert((
                        parent.clone(),
                        prefix.to_string(),
                        ext.to_string(),
                    )) {
                        index
                            .numbered_pack_dirs
                            .entry(key_pair)
                            .or_default()
                            .push(parent);
                    }
                }
                index.names.entry(name).or_default().push(key.clone());
                index.files.insert(key);
            }
        }
        index.is_renpy = index.dirs.contains_key("renpy")
            || index.exts.contains("rpa")
            || index.exts.contains("rpyb")
            || index.exts.contains("rpyc");
        index.has_kirikiri = index.exts.contains("xp3") || index.exts.contains("tpm");
        index
    }

    /// 游戏中是否存在同名文件（忽略大小写，不限位置）。
    pub fn has_file_name(&self, name: &str) -> bool {
        self.names.contains_key(&name.to_lowercase())
    }

    fn original_dir(&self, key: &str) -> String {
        self.dirs
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    fn has_existing_ancestor(&self, mut dir: &str) -> bool {
        loop {
            dir = parent_of(dir);
            if dir.is_empty() {
                return false;
            }
            if self.dirs.contains_key(dir) {
                return true;
            }
        }
    }

    fn is_known_ext(&self, ext: Option<&str>) -> bool {
        ext.is_some_and(|e| self.exts.contains(e) || (self.is_renpy && RENPY_EXTS.contains(&e)))
    }

    fn dir_has_ext(&self, dir: &str, ext: &str) -> bool {
        self.dir_exts.get(dir).is_some_and(|set| set.contains(ext))
            || (self.is_renpy && dir == "game" && RENPY_EXTS.contains(&ext))
    }

    /// 若某后缀不出现在游戏根 / 主程序目录，且 80% 以上集中于单一子目录（如 `.rpa` → `game`、`.pak` → `.../paks`），
    /// 返回该专属子目录；Kirikiri 的 `.xp3` 因 `patch*.xp3` 固定从主程序目录加载而除外。
    fn exclusive_ext_dir(&self, ext: &str) -> Option<&str> {
        if ext == "xp3" || DOC_EXTENSIONS.contains(&ext) {
            return None;
        }
        if self.dir_has_ext("", ext) || self.dir_has_ext(&self.exe_dir, ext) {
            return None;
        }
        let by_dir = self.ext_dirs.get(ext)?;
        let total: usize = by_dir.values().sum();
        if total == 0 {
            return None;
        }
        by_dir
            .iter()
            .max_by_key(|(_, count)| *count)
            .filter(|(dir, count)| !dir.is_empty() && *count * 5 >= total * 4)
            .map(|(dir, _)| dir.as_str())
    }

    /// 判断文件是否为应剔除的说明文档（保护 `steam_appid.txt`、NScripter 数字脚本 `0.txt` 及 HTML 引擎页面）。
    fn is_doc_file(&self, name: &str, ext: Option<&str>) -> bool {
        if name == "steam_appid.txt" {
            return false;
        }
        let stem = stem_of(name);
        match ext {
            None => DOC_EXACT_NAMES.contains(&name),
            Some("txt") => !(!stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit())),
            Some("htm" | "html") if self.exts.contains("html") || self.exts.contains("htm") => {
                DOC_KEYWORDS.iter().any(|k| stem.contains(k))
            }
            Some(e) => DOC_EXTENSIONS.contains(&e),
        }
    }

    fn is_patched_launcher(&self, name: &str, ext: Option<&str>) -> bool {
        if ext != Some("exe") {
            return false;
        }
        let stem = stem_of(name);
        if is_standalone_exe(stem) {
            return false;
        }
        is_patch_name(name, ext)
            || stem.contains("loader")
            || stem.contains("launch")
            || stem.contains("启动")
            || self
                .main_exe_stem
                .as_deref()
                .filter(|s| s.len() >= 2)
                .is_some_and(|main| stem != main && stem.starts_with(main))
    }

    fn has_dotted_sibling(&self, parent: &str, name: &str) -> bool {
        dotted_base(name).is_some_and(|base| {
            self.files.contains(&join_key(parent, base))
                || self
                    .files
                    .contains(&join_key(parent, &format!("{base}.000")))
        })
    }

    fn has_numbered_pack_sibling(&self, parent: &str, name: &str) -> bool {
        numbered_pack_key(name).is_some_and(|(prefix, ext)| {
            self.numbered_packs
                .contains(&(parent.to_string(), prefix.to_string(), ext.to_string()))
        })
    }

    fn mod_framework_at_exe_dir(&self, target: &str) -> Option<&'static str> {
        let rel_to_exe = sub_rel(&self.exe_dir, target)?;
        if !rel_to_exe.contains('/') {
            return None;
        }
        let top = top_segment_of(rel_to_exe);
        MOD_FRAMEWORKS.iter().copied().find(|&fw| fw == top)
    }

    fn is_renpy_tl_path(&self, target: &str) -> bool {
        self.is_renpy
            && sub_rel(&join_key(&self.exe_dir, "game/tl"), target)
                .is_some_and(|rest| !rest.is_empty())
    }
}

/// 一个可选的补丁根方案。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchRootCandidate {
    /// 候选补丁根相对暂存目录的路径（`/` 分隔，空串表示根目录）。
    pub root_rel: String,
    /// 补丁根映射到的游戏目录（相对安装目录，空串表示游戏根目录）。
    pub mount: String,
    pub score: f64,
    pub file_count: usize,
    /// 将覆盖游戏原文件的数量（同名同路径）。
    pub overwrite_count: usize,
    /// 将新增到游戏目录的文件数量。
    pub added_count: usize,
    /// 若干示例目标路径（优先展示主程序与覆盖文件）。
    pub samples: Vec<String>,
    /// 导入时剔除的说明文档（相对候选补丁根）。
    pub excluded: Vec<String>,
}

/// 识别结果：候选按推荐程度排序，首项为推荐方案。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchDetection {
    pub candidates: Vec<PatchRootCandidate>,
    /// 是否需要用户确认（证据不足、得分接近、存在平行变体或裁切了兄弟目录）。
    pub ambiguous: bool,
}

struct TreeFile {
    rel: String,
    key: String,
    name: String,
    ext: Option<String>,
}

struct DirNode {
    key: String,
    rel: String,
    children: Vec<usize>,
    files: Vec<usize>,
}

struct PatchTree {
    files: Vec<TreeFile>,
    dirs: Vec<DirNode>,
    dir_lookup: HashMap<String, usize>,
}

impl PatchTree {
    fn scan(root: &Path) -> Self {
        let mut tree = Self {
            files: Vec::new(),
            dirs: vec![DirNode {
                key: String::new(),
                rel: String::new(),
                children: Vec::new(),
                files: Vec::new(),
            }],
            dir_lookup: HashMap::from([(String::new(), 0)]),
        };
        let walker = WalkDir::new(root)
            .min_depth(1)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| !is_junk_name(e.file_name()));
        for entry in walker.flatten() {
            let Some(rel) = rel_key(root, entry.path()) else {
                continue;
            };
            let key = rel.to_lowercase();
            if entry.file_type().is_dir() {
                if entry.depth() <= MAX_CANDIDATE_DEPTH {
                    let idx = tree.dirs.len();
                    if let Some(&parent_idx) = tree.dir_lookup.get(parent_of(&key)) {
                        tree.dirs[parent_idx].children.push(idx);
                    }
                    tree.dir_lookup.insert(key.clone(), idx);
                    tree.dirs.push(DirNode {
                        key,
                        rel,
                        children: Vec::new(),
                        files: Vec::new(),
                    });
                }
            } else if entry.file_type().is_file() {
                let file_idx = tree.files.len();
                tree.dirs[0].files.push(file_idx);
                for (slash, _) in key.match_indices('/').take(MAX_CANDIDATE_DEPTH) {
                    if let Some(&dir_idx) = tree.dir_lookup.get(&key[..slash]) {
                        tree.dirs[dir_idx].files.push(file_idx);
                    }
                }
                let name = name_of(&key).to_string();
                let ext = ext_of(&name).map(str::to_string);
                tree.files.push(TreeFile {
                    rel,
                    key,
                    name,
                    ext,
                });
                if tree.files.len() >= MAX_PATCH_FILES {
                    break;
                }
            }
        }
        tree
    }

    /// 判断直接子目录是否为无子层级的纯说明文档目录（如 `使用说明/必读.txt`）。
    fn is_pure_doc_subdir(&self, child_idx: usize, mount: &str, index: &GameIndex) -> bool {
        let child = &self.dirs[child_idx];
        let name = name_of(&child.key);
        if !is_doc_dir_name(name) || !child.children.is_empty() || child.files.is_empty() {
            return false;
        }
        let target_dir = join_key(mount, name);
        if index.dirs.contains_key(&target_dir) {
            return false;
        }
        child.files.iter().all(|&fi| {
            let f = &self.files[fi];
            index.is_doc_file(&f.name, f.ext.as_deref())
                && !index.files.contains(&join_key(&target_dir, &f.name))
        })
    }

    /// 推断候选根 `dir_idx` 可能映射到的游戏目录（小写），首项恒为游戏根目录。
    fn mount_hypotheses(&self, dir_idx: usize, index: &GameIndex) -> Vec<String> {
        let node = &self.dirs[dir_idx];
        let dir = &node.key;
        let depth = depth_of(dir);
        let mut votes: HashMap<String, f64> = HashMap::new();
        let mut vote = |mount: &str, weight: f64| {
            if !mount.is_empty() && weight > 0.0 {
                *votes.entry(mount.to_string()).or_default() += weight;
            }
        };

        if !index.exe_dir.is_empty() {
            vote(&index.exe_dir, 1.0);
        }

        let strip_rel_dir = |hit_dir: &str, rel_parent: &str| -> Option<String> {
            if rel_parent.is_empty() {
                Some(hit_dir.to_string())
            } else {
                hit_dir
                    .strip_suffix(rel_parent)
                    .and_then(|p| p.strip_suffix('/'))
                    .map(str::to_string)
            }
        };

        for &i in &node.files {
            let file = &self.files[i];
            let rel = strip_segments(&file.key, depth);
            let rel_parent = parent_of(rel);
            if rel_parent.is_empty() && index.is_doc_file(&file.name, file.ext.as_deref()) {
                continue;
            }

            // 同名文件：按同名文件在游戏中的稀有度与相对路径深度加权投票
            if let Some(hits) = index.names.get(&file.name)
                && !hits.is_empty()
                && hits.len() <= MAX_NAME_HITS
            {
                let weight = (10.0 / hits.len() as f64) * (1 + depth_of(rel_parent)) as f64;
                for hit in hits {
                    if let Some(prefix) = hit.strip_suffix(rel).and_then(|p| p.strip_suffix('/')) {
                        vote(prefix, weight);
                    }
                }
            }

            // 点号数字封包（如 `root.pfs.001` 对齐 `root.pfs` 所在目录）
            if let Some(base) = dotted_base(&file.name) {
                for key in [base, &format!("{base}.000")] {
                    if let Some(hits) = index.names.get(key)
                        && hits.len() <= MAX_NAME_HITS
                    {
                        let weight = 8.0 / hits.len() as f64;
                        for hit in hits {
                            if let Some(m) = strip_rel_dir(parent_of(hit), rel_parent) {
                                vote(&m, weight);
                            }
                        }
                    }
                }
            }

            // 顺序编号封包（如 `data01001.arc` 对齐 `data01000.arc` 所在目录）
            if let Some((prefix, ext)) = numbered_pack_key(&file.name)
                && let Some(dirs) = index
                    .numbered_pack_dirs
                    .get(&(prefix.to_string(), ext.to_string()))
                && dirs.len() <= MAX_NAME_HITS
            {
                let weight = 4.0 / dirs.len() as f64;
                for hit_dir in dirs {
                    if let Some(m) = strip_rel_dir(hit_dir, rel_parent) {
                        vote(&m, weight);
                    }
                }
            }

            // 后缀专属目录（如松散 `.rpa` → `game`、`*_P.pak` → `.../content/paks`）
            if let Some(ext) = file.ext.as_deref()
                && let Some(ext_home) = index.exclusive_ext_dir(ext)
                && let Some(m) = strip_rel_dir(ext_home, rel_parent)
            {
                vote(&m, 3.0);
            }
        }

        // 同目录名：候选根的直接子目录与游戏目录同名，挂载到该游戏目录的父目录
        for &child_idx in &node.children {
            let child_name = name_of(&self.dirs[child_idx].key);
            if is_doc_dir_name(child_name) {
                continue;
            }
            if let Some(hits) = index.dir_names.get(child_name)
                && !hits.is_empty()
                && hits.len() <= MAX_NAME_HITS
            {
                let weight = 3.0 / hits.len() as f64;
                for hit in hits {
                    vote(parent_of(hit), weight);
                }
            }
        }

        // 候选根自身与游戏目录同名，挂载到该游戏目录
        if !dir.is_empty()
            && let Some(hits) = index.dir_names.get(name_of(dir))
            && !hits.is_empty()
            && hits.len() <= MAX_NAME_HITS
        {
            let weight = 4.0 / hits.len() as f64;
            for hit in hits {
                vote(hit, weight);
            }
        }

        let mut ranked: Vec<(String, f64)> = votes.into_iter().collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        std::iter::once(String::new())
            .chain(ranked.into_iter().take(MAX_MOUNTS).map(|(m, _)| m))
            .collect()
    }

    fn evaluate(&self, dir_idx: usize, mount: &str, index: &GameIndex) -> Option<Evaluation> {
        let node = &self.dirs[dir_idx];
        let (dir, dir_rel) = (node.key.as_str(), node.rel.as_str());
        let depth = depth_of(dir);
        let mount_rel = index.original_dir(mount);
        let doc_subdirs: HashSet<&str> = node
            .children
            .iter()
            .copied()
            .filter(|&c_idx| self.is_pure_doc_subdir(c_idx, mount, index))
            .map(|c_idx| name_of(&self.dirs[c_idx].key))
            .collect();

        let mut score = 0.0;
        let mut main_sample = None;
        let (mut overwrite, mut added) = (Vec::new(), Vec::new());
        let mut excluded = Vec::new();
        let mut seen_frameworks: HashSet<&str> = HashSet::new();
        let mut seen_wrapper_dirs: HashSet<String> = HashSet::new();
        let mut unrelated_dir_penalties: HashMap<String, f64> = HashMap::new();
        let mut matched_existing_structure = false;

        for &i in &node.files {
            let file = &self.files[i];
            let rel = strip_segments(&file.key, depth);
            let rel_parent = parent_of(rel);
            let target = join_key(mount, rel);
            let rel_original = strip_segments(&file.rel, depth);

            if !index.files.contains(&target) {
                let top_rel_seg = top_segment_of(rel);
                let is_root_doc =
                    rel_parent.is_empty() && index.is_doc_file(&file.name, file.ext.as_deref());
                let is_subdir_doc = rel.contains('/') && doc_subdirs.contains(top_rel_seg);
                if is_root_doc || is_subdir_doc {
                    excluded.push(rel_original.to_string());
                    continue;
                }
            }

            let sample = join_key(&mount_rel, rel_original);
            if index.files.contains(&target) {
                let is_main = index.main_exe.as_deref() == Some(target.as_str());
                score += W_OVERWRITE + if is_main { W_MAIN_EXE } else { 0.0 };
                matched_existing_structure = true;
                if is_main && main_sample.is_none() {
                    main_sample = Some(sample);
                } else {
                    overwrite.push(sample);
                }
                continue;
            }

            added.push(sample);

            if let Some(framework) = index.mod_framework_at_exe_dir(&target) {
                if seen_frameworks.insert(framework) {
                    score += W_MOD_FRAMEWORK;
                    matched_existing_structure = true;
                }
                continue;
            }
            if index.is_renpy_tl_path(&target) && seen_frameworks.insert("renpy_tl") {
                score += W_PATCH_NAME;
                matched_existing_structure = true;
            }

            let parent = parent_of(&target);
            let ext = file.ext.as_deref();
            let known_ext = index.is_known_ext(ext);
            let at_exe_dir = parent == index.exe_dir;
            let at_root_or_exe = parent.is_empty() || at_exe_dir;
            let in_existing_dir = index.dirs.contains_key(parent);
            let in_existing_ancestor = !in_existing_dir && index.has_existing_ancestor(parent);
            let valid_patch_dir = at_root_or_exe || in_existing_dir || in_existing_ancestor;

            let structural_subdir =
                !rel_parent.is_empty() || (!dir.is_empty() && name_of(dir) == name_of(parent));
            let dir_has_ext = ext.is_some_and(|e| index.dir_has_ext(parent, e));
            let exclusive_home_match =
                ext.is_some_and(|e| index.exclusive_ext_dir(e) == Some(parent));

            if in_existing_dir && structural_subdir {
                matched_existing_structure = true;
                score += if known_ext {
                    W_SUBDIR_SAME_EXT
                } else {
                    W_SUBDIR
                };
            } else if in_existing_dir {
                if exclusive_home_match {
                    matched_existing_structure = true;
                    score += W_SUBDIR_SAME_EXT;
                } else if dir_has_ext {
                    score += W_ROOT_SAME_EXT;
                }
            } else if at_root_or_exe {
                if known_ext {
                    let root_native =
                        dir_has_ext || (at_exe_dir && index.has_kirikiri && ext == Some("xp3"));
                    score += if root_native {
                        W_ROOT_SAME_EXT
                    } else {
                        W_ROOT_GLOBAL_EXT
                    };
                }
            } else if in_existing_ancestor {
                matched_existing_structure = true;
                let is_asset = ext.is_some_and(|e| COMMON_PATCH_ASSET_EXTS.contains(&e));
                score += if known_ext {
                    W_ANCESTOR_SAME_EXT
                } else if is_asset {
                    W_ANCESTOR_ASSET
                } else {
                    W_ANCESTOR_OTHER
                };
            } else {
                let top_target_dir = top_segment_of(&target);
                if is_wrapper_dir_name(top_target_dir)
                    && seen_wrapper_dirs.insert(top_target_dir.to_string())
                {
                    score += P_WRAPPER_DIR;
                }
                let is_standalone_tool =
                    ext == Some("exe") && is_standalone_exe(stem_of(&file.name));
                let is_asset = !is_standalone_tool
                    && (known_ext || ext.is_some_and(|e| COMMON_PATCH_ASSET_EXTS.contains(&e)));
                if !is_asset {
                    let entry = unrelated_dir_penalties
                        .entry(top_target_dir.to_string())
                        .or_default();
                    let next = (*entry + P_UNRELATED).max(P_UNRELATED_DIR_CAP);
                    score += next - *entry;
                    *entry = next;
                }
            }

            if index.names.contains_key(&file.name) {
                score += P_MISPLACED;
            }

            // 引擎与挂载锚点加分（仅在合法游戏目录层级生效，防止包裹目录误拿补丁名加分）
            if index.has_dotted_sibling(parent, &file.name) {
                matched_existing_structure = true;
                score += W_PATCH_SIBLING;
            } else if at_exe_dir && is_hook_file(&file.name) {
                matched_existing_structure = true;
                score += W_HOOK_FILE;
            } else if at_exe_dir && index.is_patched_launcher(&file.name, ext) {
                matched_existing_structure = true;
                score += W_PATCHED_EXE;
            } else if at_exe_dir && index.has_kirikiri && file.name == "xp3filter.tjs" {
                matched_existing_structure = true;
                score += W_PATCH_NAME;
            } else if valid_patch_dir
                && ((known_ext
                    && (dir_has_ext
                        || exclusive_home_match
                        || (at_exe_dir && index.has_kirikiri && ext == Some("xp3"))
                        || in_existing_dir
                        || in_existing_ancestor)
                    && is_patch_name(&file.name, ext))
                    || index.has_numbered_pack_sibling(parent, &file.name))
            {
                score += W_PATCH_NAME;
            }
        }

        let overwrite_count = overwrite.len() + usize::from(main_sample.is_some());
        let added_count = added.len();
        let file_count = overwrite_count + added_count;
        if file_count == 0 {
            return None;
        }

        // 候选目录名与游戏根目录同名（若游戏中已有同名顶层子目录如 Unreal 工程目录，则需已有结构匹配佐证）
        if mount == index.exe_dir
            && !dir.is_empty()
            && name_of(dir) == index.root_name
            && (!index.dirs.contains_key(&index.root_name) || matched_existing_structure)
        {
            score += W_ROOT_NAME;
        }
        score -= P_DEPTH * depth as f64 + P_MOUNT * depth_of(mount) as f64;

        let samples = main_sample
            .into_iter()
            .chain(overwrite)
            .chain(added)
            .take(MAX_SAMPLES)
            .collect();
        Some(Evaluation {
            dir_key: dir.to_string(),
            mount_key: mount.to_string(),
            candidate: PatchRootCandidate {
                root_rel: dir_rel.to_string(),
                mount: mount_rel,
                score,
                file_count,
                overwrite_count,
                added_count,
                samples,
                excluded,
            },
        })
    }
}

#[derive(Clone)]
struct Evaluation {
    dir_key: String,
    mount_key: String,
    candidate: PatchRootCandidate,
}

impl Evaluation {
    /// 判断 `self` 的有效文件映射集合是否为 `other` 的子集（同一对齐方式的不同目录视图）。
    fn is_view_of(&self, other: &Self) -> bool {
        if let Some(sub) = sub_rel(&other.dir_key, &self.dir_key) {
            self.mount_key == join_key(&other.mount_key, sub)
        } else if let Some(sub) = sub_rel(&self.dir_key, &other.dir_key) {
            other.mount_key == join_key(&self.mount_key, sub)
                && self.candidate.file_count == other.candidate.file_count
        } else {
            false
        }
    }

    /// 判断 `self` 是否与 `anc` 处于同一路径对齐、但通过丢弃 `anc` 的部分兄弟文件缩减了范围。
    fn is_strict_restriction_of(&self, anc: &Self) -> bool {
        sub_rel(&anc.dir_key, &self.dir_key).is_some_and(|sub| {
            !sub.is_empty()
                && self.mount_key == join_key(&anc.mount_key, sub)
                && anc.candidate.file_count > self.candidate.file_count
        })
    }

    /// 判断两个候选是否来自暂存树中互不重叠的平行子目录（如「简体 / 繁体」「全年龄 / R18」）。
    fn is_disjoint_from(&self, other: &Self) -> bool {
        sub_rel(&self.dir_key, &other.dir_key).is_none()
            && sub_rel(&other.dir_key, &self.dir_key).is_none()
    }
}

fn is_confident(candidate: &PatchRootCandidate) -> bool {
    candidate.overwrite_count > 0 || candidate.score >= MIN_CONFIDENT_SCORE
}

/// 在暂存目录 `root` 中识别真正的补丁根目录及其在游戏目录中的挂载点。
pub fn detect_patch_roots(root: &Path, index: &GameIndex) -> PatchDetection {
    let tree = PatchTree::scan(root);
    let mut evaluations = Vec::new();
    for dir_idx in 0..tree.dirs.len() {
        if tree.dirs[dir_idx].files.is_empty() {
            continue;
        }
        for mount in tree.mount_hypotheses(dir_idx, index) {
            evaluations.extend(tree.evaluate(dir_idx, &mount, index));
        }
    }
    evaluations.sort_by(|a, b| {
        b.candidate
            .score
            .total_cmp(&a.candidate.score)
            .then_with(|| {
                b.candidate
                    .overwrite_count
                    .cmp(&a.candidate.overwrite_count)
            })
            .then_with(|| depth_of(&a.dir_key).cmp(&depth_of(&b.dir_key)))
            .then_with(|| depth_of(&a.mount_key).cmp(&depth_of(&b.mount_key)))
            .then_with(|| a.candidate.root_rel.cmp(&b.candidate.root_rel))
            .then_with(|| a.candidate.mount.cmp(&b.candidate.mount))
    });
    select_candidates(evaluations)
}

fn select_candidates(evaluations: Vec<Evaluation>) -> PatchDetection {
    let is_root = |e: &Evaluation| e.dir_key.is_empty() && e.mount_key.is_empty();
    let top_positive = evaluations.first().is_some_and(|e| e.candidate.score > 0.0);

    // 若最高分方案仅是某个父目录方案丢弃兄弟文件后的同对齐子集，保留该完整父方案供用户确认
    let restricted_parent = evaluations.first().and_then(|best| {
        evaluations[1..]
            .iter()
            .find(|anc| best.is_strict_restriction_of(anc))
            .cloned()
    });

    let mut picked: Vec<Evaluation> = Vec::new();
    let mut fallback = None;
    for eval in evaluations {
        let allow_score = !top_positive || eval.candidate.score > 0.0;
        let listed = picked.len() < MAX_CANDIDATES
            && (picked.is_empty() || allow_score)
            && !picked.iter().any(|p| eval.is_view_of(p));
        if listed {
            picked.push(eval);
        } else if fallback.is_none() && is_root(&eval) {
            fallback = Some(eval);
        }
    }

    if let Some(parent) = restricted_parent
        && !picked.iter().any(|p| parent.is_view_of(p))
    {
        picked.push(parent);
    }

    // 始终保留「暂存根目录 → 游戏根目录」作为兜底选项
    if let Some(root) = fallback
        && !picked.iter().any(|p| root.is_view_of(p))
    {
        picked.push(root);
    }

    let ambiguous = picked.first().is_none_or(|best| {
        let confident = is_confident(&best.candidate);
        let has_close_rival = picked[1..]
            .iter()
            .any(|e| e.candidate.score >= best.candidate.score * AMBIGUITY_RATIO);
        let has_sibling_variant = picked[1..]
            .iter()
            .any(|e| e.is_disjoint_from(best) && is_confident(&e.candidate));
        let dropped_siblings = picked[1..]
            .iter()
            .any(|anc| best.is_strict_restriction_of(anc));
        !confident || has_close_rival || has_sibling_variant || dropped_siblings
    });
    PatchDetection {
        candidates: picked.into_iter().map(|e| e.candidate).collect(),
        ambiguous,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::util::generate_id;

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(generate_id("vnbox-patch-detect"));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn files(&self, sub: &str, files: &[&str]) -> PathBuf {
            let root = self.0.join(sub);
            fs::create_dir_all(&root).unwrap();
            for file in files {
                let path = root.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, file.as_bytes()).unwrap();
            }
            root
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const GAME: &[&str] = &[
        "Game.exe",
        "data.xp3",
        "data/scenario.xp3",
        "data/bgm.xp3",
        "plugin/wuvorbis.dll",
        "savedata/system.ksd",
    ];

    fn detect(temp: &Temp, patch: &[&str]) -> PatchDetection {
        detect_for(temp, "Game", GAME, Some("Game.exe"), patch)
    }

    fn detect_for(
        temp: &Temp,
        game_dir: &str,
        game_files: &[&str],
        main_exe: Option<&str>,
        patch: &[&str],
    ) -> PatchDetection {
        let case_id = generate_id("case");
        let game = temp.files(&format!("{case_id}/{game_dir}"), game_files);
        let index = GameIndex::scan(&game, main_exe);
        detect_patch_roots(&temp.files(&format!("{case_id}/patch"), patch), &index)
    }

    #[test]
    fn strips_wrapper_folders_and_readme() {
        let temp = Temp::new();
        let result = detect(
            &temp,
            &[
                "汉化补丁v1.0/使用说明.txt",
                "汉化补丁v1.0/Game/Game.exe",
                "汉化补丁v1.0/Game/data/scenario.xp3",
                "汉化补丁v1.0/Game/plugin/font.dll",
                "汉化补丁v1.0/Game/readme.txt",
            ],
        );
        assert!(!result.ambiguous, "{result:#?}");
        let best = &result.candidates[0];
        assert_eq!(best.root_rel, "汉化补丁v1.0/Game");
        assert_eq!(best.mount, "");
        assert_eq!((best.overwrite_count, best.added_count), (2, 1));
        assert_eq!(best.excluded, ["readme.txt"]);
    }

    #[test]
    fn infers_sub_directory_mount_from_same_name_files() {
        let temp = Temp::new();
        let result = detect(&temp, &["scenario.xp3", "bgm.xp3", "说明.txt"]);
        assert!(!result.ambiguous, "{result:#?}");
        assert_eq!(result.candidates[0].mount, "data");
        assert_eq!(result.candidates[0].overwrite_count, 2);
    }

    #[test]
    fn keeps_directory_name_feature_for_new_files() {
        let temp = Temp::new();
        let result = detect(&temp, &["plugin/new_font.dll", "plugin/extra.dll"]);
        let best = &result.candidates[0];
        assert_eq!((best.root_rel.as_str(), best.mount.as_str()), ("", ""));
        assert_eq!(best.added_count, 2);
    }

    #[test]
    fn recognizes_kirikiri_patch_naming() {
        let temp = Temp::new();
        let result = detect(&temp, &["patch.xp3"]);
        assert!(!result.ambiguous, "{result:#?}");
        assert_eq!(result.candidates[0].mount, "");
    }

    #[test]
    fn strips_multi_level_wrappers_around_patch_xp3() {
        let temp = Temp::new();
        let result = detect(
            &temp,
            &[
                "v1.0/[某某汉化组]汉化补丁/patch.xp3",
                "v1.0/[某某汉化组]汉化补丁/xp3filter.tjs",
                "v1.0/[某某汉化组]汉化补丁/使用说明/必读.txt",
            ],
        );
        assert!(!result.ambiguous, "{result:#?}");
        let best = &result.candidates[0];
        assert_eq!(best.root_rel, "v1.0/[某某汉化组]汉化补丁");
        assert_eq!(best.mount, "");
        assert_eq!(best.added_count, 2);
        assert_eq!(best.excluded, ["使用说明/必读.txt"]);
    }

    #[test]
    fn preserves_new_font_and_voice_sibling_directories() {
        let temp = Temp::new();
        let mut patch = vec![
            "汉化补丁/data/scenario.xp3".to_string(),
            "汉化补丁/fonts/simhei.ttf".to_string(),
            "汉化补丁/fonts/msyh.ttc".to_string(),
        ];
        for i in 0..30 {
            patch.push(format!("汉化补丁/voice/{i:04}.ogg"));
        }
        let refs: Vec<&str> = patch.iter().map(String::as_str).collect();
        let result = detect(&temp, &refs);
        assert!(!result.ambiguous, "{result:#?}");
        let best = &result.candidates[0];
        assert_eq!(
            (best.root_rel.as_str(), best.mount.as_str()),
            ("汉化补丁", "")
        );
        assert_eq!((best.overwrite_count, best.added_count), (1, 32));
    }

    #[test]
    fn recognizes_proxy_dll_and_localized_launcher_hooks() {
        let temp = Temp::new();
        let result = detect_for(
            &temp,
            "MyVN",
            &["MyVN.exe", "arc0.bin", "arc1.bin"],
            Some("MyVN.exe"),
            &[
                "汉化补丁v1.2/version.dll",
                "汉化补丁v1.2/MyVN_chs.exe",
                "汉化补丁v1.2/chs/script.cpk",
                "汉化补丁v1.2/steam_appid.txt",
                "汉化补丁v1.2/汉化说明.txt",
            ],
        );
        assert!(!result.ambiguous, "{result:#?}");
        let best = &result.candidates[0];
        assert_eq!(best.root_rel, "汉化补丁v1.2");
        assert_eq!(best.mount, "");
        assert_eq!(best.added_count, 4);
        assert_eq!(best.excluded, ["汉化说明.txt"]);
    }

    #[test]
    fn recognizes_artemis_dotted_archive_and_numbered_packs() {
        let temp = Temp::new();
        let artemis = detect_for(
            &temp,
            "ArtemisVN",
            &["Game.exe", "pac/root.pfs", "pac/root.pfs.000"],
            Some("Game.exe"),
            &["补丁/root.pfs.001"],
        );
        assert!(!artemis.ambiguous, "{artemis:#?}");
        assert_eq!(
            (
                artemis.candidates[0].root_rel.as_str(),
                artemis.candidates[0].mount.as_str()
            ),
            ("补丁", "pac")
        );

        let bgi = detect_for(
            &temp,
            "BgiVN",
            &["BGI.exe", "data01000.arc", "sysgrp.arc"],
            Some("BGI.exe"),
            &["汉化补丁/data01001.arc"],
        );
        assert!(!bgi.ambiguous, "{bgi:#?}");
        assert_eq!(
            (
                bgi.candidates[0].root_rel.as_str(),
                bgi.candidates[0].mount.as_str()
            ),
            ("汉化补丁", "")
        );
    }

    #[test]
    fn handles_renpy_translation_dirs_and_loose_rpa() {
        let temp = Temp::new();
        let renpy_game = &[
            "VN.exe",
            "game/archive.rpa",
            "game/cache/bytecode-39.rpyb",
            "renpy/common.py",
        ];
        let tl = detect_for(
            &temp,
            "RenPyVN",
            renpy_game,
            Some("VN.exe"),
            &[
                "汉化补丁/game/tl/chinese/script.rpyc",
                "汉化补丁/game/tl/chinese/screens.rpyc",
                "汉化补丁/game/tl/chinese/SourceHanSans.otf",
            ],
        );
        assert!(!tl.ambiguous, "{tl:#?}");
        assert_eq!(
            (
                tl.candidates[0].root_rel.as_str(),
                tl.candidates[0].mount.as_str()
            ),
            ("汉化补丁", "")
        );

        let temp2 = Temp::new();
        let loose = detect_for(
            &temp2,
            "RenPyVN",
            renpy_game,
            Some("VN.exe"),
            &["patch.rpa"],
        );
        assert!(!loose.ambiguous, "{loose:#?}");
        assert_eq!(
            (
                loose.candidates[0].root_rel.as_str(),
                loose.candidates[0].mount.as_str()
            ),
            ("", "game")
        );
    }

    #[test]
    fn handles_unreal_pak_and_same_name_project_subdir() {
        let temp = Temp::new();
        let ue_game = &[
            "Mahoyo.exe",
            "Engine/Binaries/Win64/CrashReportClient.exe",
            "Mahoyo/Content/Paks/pakchunk0-WindowsNoEditor.pak",
        ];
        let result = detect_for(
            &temp,
            "Mahoyo",
            ue_game,
            Some("Mahoyo.exe"),
            &["Mahoyo/Content/Paks/pakchunk0-WindowsNoEditor_P.pak"],
        );
        assert!(!result.ambiguous, "{result:#?}");
        assert_eq!(
            (
                result.candidates[0].root_rel.as_str(),
                result.candidates[0].mount.as_str()
            ),
            ("", "")
        );
    }

    #[test]
    fn recognizes_bepinex_framework_and_preserves_nscripter_digits() {
        let temp = Temp::new();
        let unity = detect_for(
            &temp,
            "UnityVN",
            &[
                "Game.exe",
                "UnityPlayer.dll",
                "Game_Data/globalgamemanagers",
            ],
            Some("Game.exe"),
            &[
                "XUnity汉化/winhttp.dll",
                "XUnity汉化/doorstop_config.ini",
                "XUnity汉化/BepInEx/core/BepInEx.dll",
                "XUnity汉化/BepInEx/config/BepInEx.cfg",
                "XUnity汉化/BepInEx/Translation/zh/Text/_AutoGeneratedTranslations.txt",
            ],
        );
        assert!(!unity.ambiguous, "{unity:#?}");
        assert_eq!(unity.candidates[0].root_rel, "XUnity汉化");
        assert_eq!(unity.candidates[0].added_count, 5);

        let nscripter = detect_for(
            &temp,
            "NScripterVN",
            &["nscr.exe", "arc.nsa", "nscript.dat"],
            Some("nscr.exe"),
            &["汉化/nscr_chs.exe", "汉化/0.txt", "汉化/readme.txt"],
        );
        assert!(!nscripter.ambiguous, "{nscripter:#?}");
        assert_eq!(nscripter.candidates[0].excluded, ["readme.txt"]);
        assert_eq!(nscripter.candidates[0].added_count, 2);
    }

    #[test]
    fn flags_sibling_variants_as_ambiguous_even_with_unequal_sizes() {
        let temp = Temp::new();
        let result = detect(
            &temp,
            &[
                "全年龄汉化/Game.exe",
                "全年龄汉化/data/scenario.xp3",
                "R18完整补丁/Game.exe",
                "R18完整补丁/data/scenario.xp3",
                "R18完整补丁/data/bgm.xp3",
                "R18完整补丁/patch2.xp3",
                "R18完整补丁/plugin/decensor.dll",
            ],
        );
        assert!(result.ambiguous, "{result:#?}");
        let roots: Vec<_> = result
            .candidates
            .iter()
            .map(|c| c.root_rel.as_str())
            .collect();
        assert!(
            roots.contains(&"全年龄汉化") && roots.contains(&"R18完整补丁"),
            "{roots:?}"
        );
    }

    #[test]
    fn ignores_overlay_backup_files_during_scan() {
        let temp = Temp::new();
        let game = temp.files(
            "OverlayGame",
            &[
                "Game.exe",
                "Game.exe.bak",
                "data.xp3",
                "_vnbox/patches/overlay.json",
            ],
        );
        fs::write(
            game.join("_vnbox/patches/overlay.json"),
            r#"{"files":{"game.exe":{"path":"Game.exe","patchId":"p1","backup":"Game.exe.bak"}}}"#,
        )
        .unwrap();
        let index = GameIndex::scan(&game, Some("Game.exe"));
        assert!(!index.has_file_name("Game.exe.bak"));
        assert!(!index.exts.contains("bak"));
    }

    #[test]
    fn flags_dropped_unknown_sibling_directory_as_ambiguous() {
        let temp = Temp::new();
        let result = detect(
            &temp,
            &[
                "data/scenario.xp3",
                "神秘附属包/a.qux",
                "神秘附属包/b.qux",
                "神秘附属包/c.qux",
            ],
        );
        assert!(result.ambiguous, "{result:#?}");
        assert!(
            result
                .candidates
                .iter()
                .any(|c| c.root_rel.is_empty() && c.mount.is_empty()),
            "{result:#?}"
        );
    }

    #[test]
    fn unrelated_content_requires_confirmation() {
        let temp = Temp::new();
        let result = detect(&temp, &["foo/bar.bin", "foo/baz.qux"]);
        assert!(result.ambiguous);
        assert!(
            result
                .candidates
                .iter()
                .any(|c| c.root_rel.is_empty() && c.mount.is_empty())
        );
    }
}

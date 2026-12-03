use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::pe_version::{ExePeMetadata, is_generic_game_label, probe_exe_metadata};

use super::blacklist::BlacklistMatcher;

const MAX_SAVE_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TOTAL_CANDIDATES: usize = 56;

const INSTALL_SKIP_SUBDIRS: &[&str] = &[
    crate::save_backup::VNBOX_DIR_NAME,
    "monobleedingedge",
    "node_modules",
    "lib",
    "engine",
    "redist",
    "directx",
    "streamingassets",
    "managed",
    "plugins",
    "shadercache",
    "gpucache",
    "crashdumps",
    "logs",
];

const BINARY_OR_PACK_EXTS: &[&str] = &[
    "exe", "dll", "asar", "msi", "sys", "xp3", "rpa", "pfs", "ypf", "pak", "ucas", "utoc",
    "bundle", "assets", "arc", "afa", "int", "pck", "g00", "ogg", "mp3", "mp4", "webm", "mpg",
    "ttf", "otf",
];

const SAVE_FILE_HINT_EXTS: &[&str] = &[
    "sav", "save", "ksd", "asd", "rpgsave", "rmmzsave", "ysv", "dat", "bin", "slot",
];

#[derive(Debug, Clone)]
pub struct GameScanContext {
    pub title: String,
    pub original_title: Option<String>,
    pub developer: Option<String>,
    pub install_dir: String,
    pub exe_rel_path: String,
    pub engine: Option<String>,
    pub aliases: Vec<String>,
    pub last_played_at: Option<i64>,
}

/// 当游戏使用 `Game.exe` 或 `game` 等通用命名（或尚未刮削）时，利用 PE `VS_VERSION_INFO` 自动补全上下文。
pub fn apply_pe_metadata_to_context(ctx: &mut GameScanContext, pe: &ExePeMetadata) {
    if ctx.engine.is_none()
        && let Some(eng) = pe.detected_engine
    {
        ctx.engine = Some(eng.to_string());
    }

    if is_generic_game_label(&ctx.exe_rel_path)
        && let Some(ref orig_exe) = pe.original_exe_name
    {
        ctx.exe_rel_path = orig_exe.clone();
    }

    if let Some(ref pe_dev) = pe.developer {
        match ctx.developer {
            None => ctx.developer = Some(pe_dev.clone()),
            Some(ref cur_dev) if is_generic_game_label(cur_dev) => {
                ctx.developer = Some(pe_dev.clone());
            }
            Some(ref cur_dev)
                if !cur_dev.eq_ignore_ascii_case(pe_dev) && !ctx.aliases.contains(pe_dev) =>
            {
                ctx.aliases.push(pe_dev.clone());
            }
            _ => {}
        }
    }

    if let Some(primary) = pe.primary_title() {
        if is_generic_game_label(&ctx.title) {
            ctx.title = primary.to_string();
        }
        if ctx.original_title.is_none() && !ctx.title.eq_ignore_ascii_case(primary) {
            ctx.original_title = Some(primary.to_string());
        }
    }

    for cand_title in &pe.candidate_titles {
        if !ctx
            .aliases
            .iter()
            .any(|a| a.eq_ignore_ascii_case(cand_title))
        {
            ctx.aliases.push(cand_title.clone());
        }
    }
}

fn resolve_game_exe_path(install_dir: &str, exe_rel_path: &str) -> Option<PathBuf> {
    let exe = exe_rel_path.trim();
    if exe.is_empty() {
        return None;
    }
    let exe_p = Path::new(exe);
    if exe_p.is_absolute() {
        return Some(exe_p.to_path_buf());
    }
    let dir = install_dir.trim();
    (!dir.is_empty()).then(|| Path::new(dir).join(exe_p))
}

/// 解析目标游戏的可执行文件并尝试读取 PE 版本资源以增强扫描上下文。
pub fn enrich_context_from_disk_exe(ctx: &mut GameScanContext) {
    let exe_candidate = resolve_game_exe_path(&ctx.install_dir, &ctx.exe_rel_path).or_else(|| {
        // 若 exe_rel_path 为空，尝试在安装目录根层寻找首个 .exe
        let dir = Path::new(ctx.install_dir.trim());
        fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
            let path = entry.path();
            let is_exe = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("exe"))
                .unwrap_or(false);
            (is_exe && path.is_file()).then_some(path)
        })
    });

    if let Some(exe_path) = exe_candidate
        && exe_path.is_file()
        && let Some(pe_meta) = probe_exe_metadata(&exe_path)
    {
        apply_pe_metadata_to_context(ctx, &pe_meta);
    }
}

#[derive(Debug, Clone)]
pub struct RawDirCandidate {
    pub path: PathBuf,
    pub location_label: &'static str,
    pub file_count: u32,
    pub total_size_bytes: u64,
    pub modified_at: Option<i64>,
    pub from_unity_app_info: bool,
    pub has_save_file_hint: bool,
    pub lexical_overlap: bool,
}

#[derive(Debug)]
struct ShallowDirStats {
    valid: bool,
    file_count: u32,
    total_size_bytes: u64,
    modified_at: Option<i64>,
    has_save_file_hint: bool,
}

pub fn normalize_alnum_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn build_protected_tokens(ctx: &GameScanContext) -> Vec<String> {
    let exe_leaf = ctx
        .exe_rel_path
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let exe_stem_owned = exe_leaf
        .rsplit_once('.')
        .filter(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        .map_or(exe_leaf.as_str(), |(stem, _)| stem);
    let exe_stem = exe_stem_owned
        .trim_end_matches("_chs")
        .trim_end_matches("_cn");

    let folder_leaf = ctx
        .install_dir
        .trim_end_matches(['\\', '/'])
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();

    let generic = [
        "game",
        "krkr",
        "bgi",
        "siglusengine",
        "renpy",
        "unity",
        "vn",
    ];
    let mut out = Vec::new();

    let raw_items = std::iter::once(ctx.title.as_str())
        .chain(ctx.original_title.as_deref())
        .chain(ctx.developer.as_deref())
        .chain(std::iter::once(exe_stem))
        .chain(std::iter::once(folder_leaf.as_str()))
        .chain(ctx.aliases.iter().map(String::as_str));

    for item in raw_items {
        let key = normalize_alnum_key(item);
        if key.chars().count() >= 2 && !generic.contains(&key.as_str()) && !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

/// 浅层扫描目录内部文件，排除空目录、纯日志目录、含可执行体或只读巨型封包的目录。
fn inspect_dir_shallow(dir: &Path, is_inside_install_dir: bool) -> ShallowDirStats {
    let Ok(entries) = fs::read_dir(dir) else {
        return ShallowDirStats {
            valid: false,
            file_count: 0,
            total_size_bytes: 0,
            modified_at: None,
            has_save_file_hint: false,
        };
    };

    let dir_leaf = dir
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let is_dedicated_save_leaf = matches!(
        dir_leaf.as_str(),
        "save" | "saves" | "savedata" | "savegames" | "存档" | "游戏存档" | "セーブデータ"
    ) || dir_leaf.starts_with("savedata");

    let mut file_count = 0u32;
    let mut total_size = 0u64;
    let mut latest_mtime: Option<i64> = None;
    let mut has_candidate_file = false;
    let mut has_save_hint = is_dedicated_save_leaf;

    for (inspected, entry) in entries.flatten().enumerate() {
        if inspected >= 120 {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }

        let fname = entry.file_name().to_string_lossy().to_lowercase();
        let ext = fname.rsplit_once('.').map(|(_, ext)| ext);
        if ext.is_some_and(|e| BINARY_OR_PACK_EXTS.contains(&e)) {
            return ShallowDirStats {
                valid: false,
                file_count: 0,
                total_size_bytes: 0,
                modified_at: None,
                has_save_file_hint: false,
            };
        }

        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let len = meta.len();
        if len > MAX_SAVE_FILE_BYTES {
            return ShallowDirStats {
                valid: false,
                file_count: 0,
                total_size_bytes: 0,
                modified_at: None,
                has_save_file_hint: false,
            };
        }

        file_count += 1;
        total_size = total_size.saturating_add(len);

        if let Ok(modified) = meta.modified()
            && let Ok(dur) = modified.duration_since(UNIX_EPOCH)
        {
            let secs = dur.as_secs() as i64;
            latest_mtime = Some(latest_mtime.map_or(secs, |cur| cur.max(secs)));
        }

        if fname == "persistent"
            || ext.is_some_and(|e| SAVE_FILE_HINT_EXTS.contains(&e))
            || fname.starts_with("save")
            || fname.starts_with("slot")
        {
            has_save_hint = true;
        }

        let is_noise_ext = ext
            .is_some_and(|e| matches!(e, "log" | "dmp" | "tmp" | "lock" | "etl" | "lnk" | "txt"));
        // 吉里吉里 `savedata/*.bmp` 属于合法存档，而常规 `bgimage/*.bmp` 应排除
        let is_plain_image = ext
            .is_some_and(|e| matches!(e, "png" | "bmp" | "jpg" | "jpeg" | "webp"))
            && !is_dedicated_save_leaf;

        if len > 0 && !is_noise_ext && !is_plain_image {
            has_candidate_file = true;
        }
    }

    // 游戏安装目录内的空 `savedata` 文件夹（刚解压尚未建档）也允许作为候选返回
    let valid = has_candidate_file || (is_inside_install_dir && is_dedicated_save_leaf);

    ShallowDirStats {
        valid,
        file_count,
        total_size_bytes: total_size,
        modified_at: latest_mtime,
        has_save_file_hint: has_save_hint,
    }
}

/// Unity 确定性白名单捷径：解析 `<install_dir>/*_Data/app.info` 直达 `AppData\LocalLow\<Company>\<Product>`。
fn discover_unity_app_info_dirs(install_dir: &Path, user_profile: Option<&Path>) -> Vec<PathBuf> {
    let Some(home) = user_profile else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(install_dir) else {
        return Vec::new();
    };

    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with("_Data") {
            continue;
        }
        let app_info = entry.path().join("app.info");
        let Ok(content) = fs::read_to_string(&app_info) else {
            continue;
        };
        let mut lines = content.lines();
        let company = lines.next().unwrap_or("").trim();
        let product = lines.next().unwrap_or("").trim();
        if !crate::util::is_safe_filename(company) || !crate::util::is_safe_filename(product) {
            continue;
        }
        let target = home
            .join("AppData")
            .join("LocalLow")
            .join(company)
            .join(product);
        if target.is_dir() {
            found.push(target.clone());
            if let Ok(subs) = fs::read_dir(&target) {
                for sub in subs.flatten() {
                    if sub.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                        found.push(sub.path());
                    }
                }
            }
        }
    }
    found
}

pub fn scan_candidate_directories(
    ctx: &GameScanContext,
    blacklist: &BlacklistMatcher,
) -> Vec<RawDirCandidate> {
    let protected_tokens = build_protected_tokens(ctx);
    let mut seen = HashSet::new();
    let mut install_candidates = Vec::new();
    let mut external_candidates = Vec::new();

    let user_profile = std::env::var("USERPROFILE").ok().map(PathBuf::from);
    let install_path = PathBuf::from(ctx.install_dir.trim());

    // 1. Unity `app.info` 直达路径
    if install_path.is_dir() {
        for udir in discover_unity_app_info_dirs(&install_path, user_profile.as_deref()) {
            let key = udir.to_string_lossy().to_lowercase();
            let stats = inspect_dir_shallow(&udir, false);
            if stats.valid && seen.insert(key) {
                external_candidates.push(RawDirCandidate {
                    path: udir,
                    location_label: "Unity LocalLow",
                    file_count: stats.file_count,
                    total_size_bytes: stats.total_size_bytes,
                    modified_at: stats.modified_at,
                    from_unity_app_info: true,
                    has_save_file_hint: stats.has_save_file_hint,
                    lexical_overlap: true,
                });
            }
        }

        // 2. 游戏安装目录内部子目录扫描 (`depth <= 3`)
        let mut stack = vec![(install_path.clone(), 1u8)];
        while let Some((cur, depth)) = stack.pop() {
            let Ok(entries) = fs::read_dir(&cur) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_dir() {
                    continue;
                }
                let leaf_low = entry.file_name().to_string_lossy().to_lowercase();
                if leaf_low.starts_with('.') || INSTALL_SKIP_SUBDIRS.contains(&leaf_low.as_str()) {
                    continue;
                }
                let sub_path = entry.path();
                let stats = inspect_dir_shallow(&sub_path, true);
                if stats.valid {
                    let key = sub_path.to_string_lossy().to_lowercase();
                    if seen.insert(key) {
                        install_candidates.push(RawDirCandidate {
                            path: sub_path.clone(),
                            location_label: "游戏目录",
                            file_count: stats.file_count,
                            total_size_bytes: stats.total_size_bytes,
                            modified_at: stats.modified_at,
                            from_unity_app_info: false,
                            has_save_file_hint: stats.has_save_file_hint,
                            lexical_overlap: true,
                        });
                    }
                }
                if depth < 3 {
                    stack.push((sub_path, depth + 1));
                }
            }
        }
    }

    // 3. 系统用户目录扫描（经 SQLite Winapp2 黑名单子树剪枝）
    let mut user_roots: Vec<(&'static str, &'static str, PathBuf, u8)> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        user_roots.push(("<appdata>/roaming", "AppData", PathBuf::from(appdata), 3));
    }
    if let Some(ref home) = user_profile {
        user_roots.push((
            "<appdata>/locallow",
            "Unity LocalLow",
            home.join("AppData").join("LocalLow"),
            3,
        ));
        user_roots.push(("<savedgames>", "Saved Games", home.join("Saved Games"), 3));
        user_roots.push(("<documents>", "文档", home.join("Documents"), 3));
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        user_roots.push((
            "<appdata>/local",
            "LocalAppData",
            PathBuf::from(local_app),
            2,
        ));
    }
    if let Ok(pub_dir) = std::env::var("PUBLIC") {
        user_roots.push((
            "<publicdocuments>",
            "公共文档",
            PathBuf::from(pub_dir).join("Documents"),
            3,
        ));
    }

    for (scope, label, root_dir, max_depth) in user_roots {
        if !root_dir.is_dir() {
            continue;
        }
        let mut stack = vec![(root_dir, String::new(), 1u8)];
        while let Some((cur, rel_prefix, depth)) = stack.pop() {
            let Ok(entries) = fs::read_dir(&cur) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let rel = if rel_prefix.is_empty() {
                    name
                } else {
                    format!("{rel_prefix}/{name}")
                };
                let full_p = entry.path();

                if blacklist.is_blacklisted(scope, &rel, &full_p, &protected_tokens) {
                    continue;
                }

                let stats = inspect_dir_shallow(&full_p, false);
                if stats.valid {
                    let key = full_p.to_string_lossy().to_lowercase();
                    if seen.insert(key) {
                        let rel_norm = normalize_alnum_key(&rel);
                        let lex_hit = protected_tokens
                            .iter()
                            .any(|tok| rel_norm.contains(tok.as_str()));
                        external_candidates.push(RawDirCandidate {
                            path: full_p.clone(),
                            location_label: label,
                            file_count: stats.file_count,
                            total_size_bytes: stats.total_size_bytes,
                            modified_at: stats.modified_at,
                            from_unity_app_info: false,
                            has_save_file_hint: stats.has_save_file_hint,
                            lexical_overlap: lex_hit,
                        });
                    }
                }

                if depth < max_depth {
                    stack.push((full_p, rel, depth + 1));
                }
            }
        }
    }

    // 优先保留词面相关、含典型存档特征、或近期修改过的候选，控制总批量推理规模 <= MAX_TOTAL_CANDIDATES；
    // 同时避免安装目录内大量子目录饿死 Unity app.info 与外部用户目录候选。
    install_candidates.sort_by(|a, b| {
        b.has_save_file_hint
            .cmp(&a.has_save_file_hint)
            .then_with(|| b.modified_at.cmp(&a.modified_at))
    });
    external_candidates.sort_by(|a, b| {
        b.from_unity_app_info
            .cmp(&a.from_unity_app_info)
            .then_with(|| b.lexical_overlap.cmp(&a.lexical_overlap))
            .then_with(|| b.has_save_file_hint.cmp(&a.has_save_file_hint))
            .then_with(|| b.modified_at.cmp(&a.modified_at))
    });

    let install_cap = if external_candidates.is_empty() {
        MAX_TOTAL_CANDIDATES
    } else {
        (MAX_TOTAL_CANDIDATES / 2)
            .max(MAX_TOTAL_CANDIDATES.saturating_sub(external_candidates.len()))
    };
    let mut combined: Vec<RawDirCandidate> =
        install_candidates.into_iter().take(install_cap).collect();
    let remaining_budget = MAX_TOTAL_CANDIDATES.saturating_sub(combined.len());
    combined.extend(external_candidates.into_iter().take(remaining_budget));
    combined
}

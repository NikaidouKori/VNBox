use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const WINAPP2_RULES_FILENAME: &str = "winapp2_rules.tsv.zst";

/// 解压后 TSV 体积上限（防止异常/损坏文件触发 OOM；正常约 0.9 MB）。
const MAX_UNCOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

const UNIVERSAL_CACHE_LEAFS: &[&str] = &[
    "gpucache",
    "code cache",
    "shadercache",
    "dawncache",
    "grshadercache",
    "d3dscache",
    "crashpad",
    "crashdumps",
    "crashreports",
    "logs",
    "temp",
    "cache",
    "caches",
    "cacheddata",
    "blob_storage",
    "service worker",
    "browsermetrics",
    "widevinecdm",
    "packages",
    "programs",
    "node_modules",
    "zig",
    "go-build",
    "gopls",
    "staticcheck",
    "npm-cache",
    "pip",
    "uv",
    "cargo",
    "tencent",
    "wechat",
    "qq",
    "dingtalk",
    "baidunetdisk",
    "feishu",
    "bytedance",
];

type WildcardRules = HashMap<(String, String), Vec<String>>;

pub struct BlacklistMatcher {
    exact_patterns: HashSet<String>,
    wildcard_by_scope_top: WildcardRules,
    installed_app_tokens: HashSet<String>,
}

/// 解析内置 `winapp2_rules.tsv.zst` 资源文件路径。
pub fn resolve_rules_path(resource_dir: Option<&Path>) -> Result<PathBuf, String> {
    crate::util::resolve_resource_file(resource_dir, &["save_finder"], WINAPP2_RULES_FILENAME)
        .ok_or_else(|| format!("未找到内置黑名单规则文件: {WINAPP2_RULES_FILENAME}"))
}

fn decompress_zst_tsv(bytes: &[u8]) -> Result<String, String> {
    let mut decoder = ruzstd::StreamingDecoder::new(bytes)
        .map_err(|e| format!("初始化 winapp2 黑名单 Zstd 解码器失败: {e}"))?;
    let mut out = Vec::new();
    decoder
        .by_ref()
        .take((MAX_UNCOMPRESSED_BYTES + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|e| format!("解压 winapp2 黑名单规则失败: {e}"))?;
    if out.len() > MAX_UNCOMPRESSED_BYTES {
        return Err(format!(
            "解压后 winapp2 黑名单规则超过上限（>{MAX_UNCOMPRESSED_BYTES} 字节）"
        ));
    }
    String::from_utf8(out).map_err(|e| format!("winapp2 黑名单规则不是有效 UTF-8: {e}"))
}

fn parse_tsv_rules(raw_tsv: &str) -> (HashSet<String>, WildcardRules) {
    let mut exact_patterns = HashSet::new();
    let mut wildcard_by_scope_top: WildcardRules = HashMap::new();

    for line in raw_tsv.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split('\t');
        let (Some(scope), Some(top_seg), Some(pat), Some(has_wc_raw), Some(_kind)) = (
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
        ) else {
            continue;
        };
        if cols.next().is_some() {
            continue;
        }
        let has_wc: u8 = has_wc_raw.trim().parse().unwrap_or(0);
        if has_wc == 0 {
            exact_patterns.insert(pat.to_string());
        } else {
            let entry = wildcard_by_scope_top
                .entry((scope.to_string(), top_seg.to_string()))
                .or_default();
            if !entry.iter().any(|existing| existing == pat) {
                entry.push(pat.to_string());
            }
        }
    }

    (exact_patterns, wildcard_by_scope_top)
}

/// 从指定 `.tsv.zst` 文件加载 Winapp2 黑名单规则并构建内存索引。
pub fn load_from_path(path: &Path) -> Result<BlacklistMatcher, String> {
    let raw_zst = fs::read(path)
        .map_err(|e| format!("读取 winapp2 黑名单规则文件失败 ({}): {e}", path.display()))?;
    let raw_tsv = decompress_zst_tsv(&raw_zst)?;
    let (exact_patterns, wildcard_by_scope_top) = parse_tsv_rules(&raw_tsv);
    let installed_app_tokens = collect_installed_program_tokens();

    Ok(BlacklistMatcher {
        exact_patterns,
        wildcard_by_scope_top,
        installed_app_tokens,
    })
}

/// 从内置 `resources/save_finder/winapp2_rules.tsv.zst` 加载黑名单规则并构建内存索引。
pub fn load(resource_dir: Option<&Path>) -> Result<BlacklistMatcher, String> {
    let rules_path = resolve_rules_path(resource_dir)?;
    load_from_path(&rules_path)
}

/// 扫描本机 `Program Files`、`Program Files (x86)` 与 `%LOCALAPPDATA%\Programs` 顶层目录名，
/// 动态补充未收录进 Winapp2 的日常桌面软件目录名。
fn collect_installed_program_tokens() -> HashSet<String> {
    let mut tokens = HashSet::new();
    let mut roots: Vec<PathBuf> = Vec::new();

    if let Ok(pf) = std::env::var("ProgramFiles") {
        roots.push(PathBuf::from(pf));
    }
    if let Ok(pfx86) = std::env::var("ProgramFiles(x86)") {
        roots.push(PathBuf::from(pfx86));
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        roots.push(PathBuf::from(local_app).join("Programs"));
    }

    let skip = [
        "steam",
        "gog galaxy",
        "epic games",
        "common files",
        "windowsapps",
    ];

    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().trim().to_lowercase();
            if name.len() >= 3 && !skip.contains(&name.as_str()) {
                tokens.insert(name);
            }
        }
    }
    tokens
}

fn is_reverse_dns_bundle(seg: &str) -> bool {
    let prefixes = ["com.", "org.", "net.", "io.", "me.", "dev.", "app."];
    prefixes.iter().any(|p| seg.starts_with(p)) && seg.chars().filter(|&c| c == '.').count() >= 2
}

/// 轻量通配符匹配（支持 `*` 与 `?`，输入均已转小写）。
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

impl BlacklistMatcher {
    pub fn exact_pattern_count(&self) -> usize {
        self.exact_patterns.len()
    }

    pub fn wildcard_pattern_count(&self) -> usize {
        self.wildcard_by_scope_top.values().map(Vec::len).sum()
    }

    pub fn rule_count(&self) -> usize {
        self.exact_pattern_count() + self.wildcard_pattern_count()
    }

    pub fn is_blacklisted(
        &self,
        scope: &str,
        rel_posix: &str,
        full_dir: &Path,
        protected_tokens: &[String],
    ) -> bool {
        let rel_low = rel_posix.trim_matches('/').to_lowercase();
        if rel_low.is_empty() {
            return false;
        }

        let segments: Vec<&str> = rel_low.split('/').collect();
        let leaf = *segments.last().unwrap_or(&"");
        let top_seg = segments[0];

        let is_cache_leaf = UNIVERSAL_CACHE_LEAFS.contains(&leaf)
            || leaf.ends_with("_cache")
            || leaf.ends_with("-cache");

        // 保护与目标游戏标题、开发商、执行文件名重合的顶层目录（仅过滤其内部纯缓存子目录）
        let top_norm = super::scanner::normalize_alnum_key(top_seg);
        let is_protected = !top_norm.is_empty()
            && protected_tokens.iter().any(|tok| {
                !tok.is_empty()
                    && (top_norm.contains(tok.as_str())
                        || (top_norm.chars().count() >= 2 && tok.contains(top_norm.as_str())))
            });
        if is_protected {
            return is_cache_leaf;
        }

        if leaf.starts_with('.') || is_reverse_dns_bundle(top_seg) || is_cache_leaf {
            return true;
        }

        // 文档目录下的代码/工程工作区（如 Documents\Code）
        if scope == "<documents>"
            && (matches!(leaf, "code" | "projects" | "repos" | "github" | "workspace")
                || full_dir.join(".git").exists())
        {
            return true;
        }

        // 顶层 Electron / Chromium 桌面壳特征（同时存在 GPUCache 与 Code Cache）
        if segments.len() == 1
            && full_dir.join("GPUCache").is_dir()
            && full_dir.join("Code Cache").is_dir()
        {
            return true;
        }

        // Winapp2 精确前缀匹配（任一祖先命中即整棵子树拦截）
        let mut acc = scope.to_string();
        let mut prefixes = Vec::with_capacity(segments.len());
        for seg in &segments {
            acc.push('/');
            acc.push_str(seg);
            if self.exact_patterns.contains(&acc) {
                return true;
            }
            prefixes.push(acc.clone());
        }

        // Winapp2 通配符匹配
        for key in [
            (scope.to_string(), top_seg.to_string()),
            (scope.to_string(), "*".to_string()),
        ] {
            if let Some(patterns) = self.wildcard_by_scope_top.get(&key) {
                for pat in patterns {
                    if prefixes.iter().any(|pref| wildcard_match(pat, pref)) {
                        return true;
                    }
                }
            }
        }

        // 本机已安装非游戏桌面程序目录名回退匹配
        let top_base =
            top_seg.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_' || c == '-');
        if self.installed_app_tokens.contains(top_seg)
            || (top_base.len() >= 3 && self.installed_app_tokens.contains(top_base))
        {
            return true;
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_bundled_winapp2_zst_rules_and_matches_expected_patterns() {
        let matcher = load(None).expect("bundled winapp2_rules.tsv.zst should load");
        assert!(matcher.exact_pattern_count() > 5000);
        assert!(matcher.wildcard_pattern_count() > 3000);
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
        assert!(matcher.is_blacklisted(
            "<appdata>/local",
            "ActionClick.WebView2/EBWebView/AutofillStrikeDatabase",
            dummy,
            &protected
        ));
        assert!(!matcher.is_blacklisted(
            "<appdata>/local",
            "ActionClick.WebView2/EBWebView/CustomSaveData",
            dummy,
            &protected
        ));
        assert!(!matcher.is_blacklisted(
            "<appdata>/roaming",
            "ゆずソフト/千恋＊万花",
            dummy,
            &protected
        ));
        assert!(matcher.is_blacklisted(
            "<appdata>/roaming",
            "ゆずソフト/GPUCache",
            dummy,
            &protected
        ));
    }

    #[test]
    fn parse_tsv_rules_handles_exact_wildcard_dedup_and_malformed_lines() {
        let sample = "\
<appdata>/local\tfoo\t<appdata>/local/foo\t0\tapp_root\r\n\
<appdata>/local\tfoo\t<appdata>/local/foo\t0\tvendor_root\n\
<appdata>/local\t*\t<appdata>/local/bar*/cache\t1\tcache_dir\n\
<appdata>/local\t*\t<appdata>/local/bar*/cache\t1\tapp_root\n\
\n\
too\tfew\tcols\n\
a\tb\tc\t0\td\textra\n";

        let (exact, wildcards) = parse_tsv_rules(sample);
        assert_eq!(exact.len(), 1);
        assert!(exact.contains("<appdata>/local/foo"));
        let wc = wildcards
            .get(&("<appdata>/local".to_string(), "*".to_string()))
            .expect("wildcard bucket should exist");
        assert_eq!(wc, &vec!["<appdata>/local/bar*/cache".to_string()]);
    }

    #[test]
    fn load_from_path_reports_missing_and_corrupt_files() {
        let missing = Path::new("C:\\nonexistent_vnbox_dir\\winapp2_rules.tsv.zst");
        assert!(load_from_path(missing).is_err());
        assert!(decompress_zst_tsv(b"not a valid zstd frame").is_err());
    }

    #[test]
    fn wildcard_match_handles_star_and_question_mark() {
        assert!(wildcard_match("abc*def", "abc123def"));
        assert!(wildcard_match("abc?def", "abcXdef"));
        assert!(!wildcard_match("abc?def", "abcdef"));
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("a*b*c", "axxxbyyyc"));
        assert!(!wildcard_match("a*b*c", "axxxbyyy"));
    }
}

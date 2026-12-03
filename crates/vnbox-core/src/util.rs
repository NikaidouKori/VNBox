use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer};

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

fn since_epoch() -> std::time::Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

/// 生成按时间递增的唯一 ID（无需额外外部依赖）。
pub fn generate_id(prefix: &str) -> String {
    let millis = since_epoch().as_millis();
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{millis:013x}-{seq:04x}")
}

pub fn unix_now() -> i64 {
    since_epoch().as_secs() as i64
}

/// 去除首尾空白，空白字符串视为 `None`。
pub fn clean_text(value: Option<String>) -> Option<String> {
    let value = value?;
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// 创建不会弹出控制台窗口的子进程命令。
pub fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// 列出内置资源子目录（如 `"7z"`、`"LE"`、`"name_extractor"`、`"save_finder"`）的候选根目录，
/// 依次覆盖显式指定的资源目录、开发/测试期 `CARGO_MANIFEST_DIR/resources`、工作区根目录 `resources` 以及当前可执行文件同级目录。
pub fn resource_dir_candidates(resource_dir: Option<&Path>, subdirs: &[&str]) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(res_dir) = resource_dir {
        for sub in subdirs {
            candidates.push(res_dir.join("resources").join(sub));
            candidates.push(res_dir.join(sub));
        }
        candidates.push(res_dir.to_path_buf());
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest_resources = manifest_dir.join("resources");
    for sub in subdirs {
        candidates.push(manifest_resources.join(sub));
    }

    if let Some(workspace_root) = manifest_dir.parent().and_then(Path::parent) {
        let workspace_resources = workspace_root.join("resources");
        for sub in subdirs {
            candidates.push(workspace_resources.join(sub));
        }
    }

    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
    {
        for sub in subdirs {
            candidates.push(exe_dir.join("resources").join(sub));
            candidates.push(exe_dir.join(sub));
        }
    }

    candidates
}

/// 在内置资源子目录中按 `subdirs` 顺序查找单个文件。
pub fn resolve_resource_file(
    resource_dir: Option<&Path>,
    subdirs: &[&str],
    filename: &str,
) -> Option<PathBuf> {
    resource_dir_candidates(resource_dir, subdirs)
        .into_iter()
        .map(|dir| dir.join(filename))
        .find(|path| path.is_file())
}

/// 根据文件魔数检测常见图片 MIME 类型。
pub fn detect_mime_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        "image/png"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && matches!(&bytes[8..12], b"avif" | b"avis")
    {
        "image/avif"
    } else {
        "application/octet-stream"
    }
}

/// 校验单个安全文件名，防止路径穿越（拒绝空串、路径分隔符、`..`、NUL 字节等）。
pub fn is_safe_filename(name: &str) -> bool {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name == "."
        || name == ".."
    {
        return false;
    }
    let path = Path::new(name);
    path.components().count() == 1 && path.file_name() == Some(OsStr::new(name))
}

/// 将显式 `null` 视为默认值（配合 `#[serde(default, deserialize_with = "null_default")]`）。
pub fn null_default<'de, D, T>(de: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(de)?.unwrap_or_default())
}

#[derive(Default)]
struct ScriptCounts {
    han: usize,
    hiragana: usize,
    katakana: usize,
    hangul: usize,
    latin: usize,
}

fn count_scripts(text: &str) -> ScriptCounts {
    use unicode_script::{Script, UnicodeScript};
    let mut counts = ScriptCounts::default();
    for ch in text.chars() {
        match ch.script() {
            Script::Han => counts.han += 1,
            Script::Hiragana => counts.hiragana += 1,
            Script::Katakana => counts.katakana += 1,
            Script::Hangul => counts.hangul += 1,
            Script::Latin => counts.latin += 1,
            _ => {}
        }
    }
    counts
}

/// 判定短标题是否为中文名：包含汉字且不含日文假名与韩文谚文。
pub fn is_chinese_title(text: &str) -> bool {
    let c = count_scripts(text);
    c.han > 0 && c.hiragana + c.katakana + c.hangul == 0
}

/// 判定长文本主体是否为中文（排除含假名的日文、韩文及以拉丁字母为主的外文）。
pub fn is_chinese_text(text: &str) -> bool {
    let c = count_scripts(text);
    if c.han == 0 {
        return false;
    }
    let (han, kana) = (c.han as f64, (c.hiragana + c.katakana) as f64);
    let kana_ratio = kana / (han + kana);
    if (c.hiragana >= 2 && kana_ratio >= 0.06) || kana_ratio >= 0.2 {
        return false;
    }
    if c.hangul > 0 && c.hangul as f64 >= han * 0.2 {
        return false;
    }
    han / (han + c.latin as f64) >= 0.25
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_chinese_titles() {
        assert!(is_chinese_title("夏日口袋"));
        assert!(is_chinese_title("時光的羈絆"));
        assert!(is_chinese_title("白色相簿2 幸福的彼端"));
        assert!(is_chinese_title("加奈…欢迎回来!!"));
        assert!(is_chinese_title("千恋＊万花"));

        assert!(!is_chinese_title("Summer Pockets"));
        assert!(!is_chinese_title("加奈～いもうと～"));
        assert!(!is_chinese_title("リトルバスターズ！"));
        assert!(!is_chinese_title("천연만화 (Senren * Banka)"));
        assert!(!is_chinese_title("   "));
    }

    #[test]
    fn detects_chinese_text() {
        assert!(is_chinese_text("这是一部关于青春与恋爱的视觉小说。"));
        assert!(!is_chinese_text(
            "これは青春と恋愛についてのビジュアルノベルです。"
        ));
        assert!(!is_chinese_text("A story about youth and love."));
        assert!(!is_chinese_text("   "));
    }

    #[test]
    fn detects_mime_type_without_misclassifying_mp4_as_avif() {
        assert_eq!(detect_mime_type(b"\x00\x00\x00\x1cftypavif"), "image/avif");
        assert_eq!(detect_mime_type(b"\x00\x00\x00\x1cftypavis"), "image/avif");
        assert_eq!(
            detect_mime_type(b"\x00\x00\x00\x1cftypisom"),
            "application/octet-stream"
        );
    }
}

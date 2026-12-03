use super::super::ExtractError;

/// 压缩包内的单个条目信息（由 `7z l -slt` 解析）。
#[derive(Debug, Clone, Default)]
pub struct ArchiveEntry {
    pub path: String,
    pub is_dir: bool,
    pub encrypted: bool,
    pub symbolic_link: Option<String>,
    pub hard_link: Option<String>,
}

/// `7z l -slt` 解析后的压缩包元数据与条目列表。
#[derive(Debug, Clone, Default)]
pub struct ArchiveListing {
    pub header_encrypted: bool,
    pub has_encrypted_entries: bool,
    pub is_multivolume: bool,
    pub entries: Vec<ArchiveEntry>,
}

impl ArchiveListing {
    pub fn is_encrypted(&self) -> bool {
        self.header_encrypted || self.has_encrypted_entries
    }

    /// 选择第一个非目录、可安全作为 7z 过滤参数且加密的文件条目，用于快速校验密码（避免全量测试大压缩包）。
    pub fn first_encrypted_file(&self) -> Option<&str> {
        let files = || {
            self.entries
                .iter()
                .filter(|e| !e.is_dir && is_safe_7z_filter_arg(&e.path))
        };
        files()
            .find(|e| e.encrypted)
            .or_else(|| files().next())
            .map(|e| e.path.as_str())
    }

    fn push_entry(&mut self, entry: Option<ArchiveEntry>) {
        if let Some(entry) = entry {
            self.has_encrypted_entries |= entry.encrypted;
            self.entries.push(entry);
        }
    }
}

/// 解析 `7z l -slt` 的结构化输出。
pub fn parse_slt_output(stdout: &str) -> ArchiveListing {
    let mut listing = ArchiveListing::default();
    let mut lines = stdout.lines().map(str::trim);

    for line in lines.by_ref() {
        if line == "----------" {
            break;
        }
        if let Some(val) = line.strip_prefix("Multivolume = ") {
            listing.is_multivolume |= val.trim() == "+";
        } else if let Some(val) = line.strip_prefix("Volumes = ") {
            listing.is_multivolume |= val.trim().parse::<u32>().unwrap_or(1) > 1;
        }
    }

    let mut current: Option<ArchiveEntry> = None;
    for line in lines {
        if line.is_empty() {
            listing.push_entry(current.take());
            continue;
        }
        let Some((key, val)) = line.split_once(" = ") else {
            continue;
        };
        let val = val.trim();
        if key.trim() == "Path" {
            let next = ArchiveEntry {
                path: val.to_string(),
                ..Default::default()
            };
            listing.push_entry(current.replace(next));
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        match key.trim() {
            "Folder" => entry.is_dir = val == "+",
            "Attributes" if val.starts_with('D') => entry.is_dir = true,
            "Encrypted" => entry.encrypted = val == "+",
            "Symbolic Link" if !val.is_empty() => entry.symbolic_link = Some(val.to_string()),
            "Hard Link" if !val.is_empty() => entry.hard_link = Some(val.to_string()),
            _ => {}
        }
    }
    listing.push_entry(current);
    listing
}

/// 解析 `-bsp1` 进度行，例如 ` 42% 3 - path/to/file.txt` 或 `100%`。
pub fn parse_progress_line(line: &str) -> Option<(u8, Option<String>)> {
    let trimmed = line.trim();
    let (num_part, rest) = trimmed.split_once('%')?;
    let num_part = num_part.trim();
    if num_part.is_empty() || !num_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pct = num_part.parse::<u8>().ok()?.min(100);
    let file = rest
        .trim()
        .split_once(" - ")
        .map(|(_, f)| f.trim().to_string())
        .filter(|s| !s.is_empty());
    Some((pct, file))
}

/// 解析 `-bb1` 输出的正在解压的文件行，例如 `- path/to/file.txt`。
pub fn parse_extracted_file_line(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("- ")?;
    (!rest.is_empty()).then(|| rest.to_string())
}

const ERROR_LINE_MARKERS: [&str; 8] = [
    "wrong password",
    "missing volume",
    "headers error",
    "unexpected end",
    "cannot open",
    "can not open",
    "data error",
    "crc failed",
];

/// 根据 7z 的输出文本和退出码归类错误原因。
pub fn classify_seven_zip_error(output: &str, exit_code: Option<i32>) -> ExtractError {
    let lower = output.to_ascii_lowercase();
    let has_any = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));

    if has_any(&[
        "wrong password",
        "cannot open encrypted archive",
        "can not open encrypted archive",
        "data error in encrypted file",
        "crc failed in encrypted file",
    ]) {
        return ExtractError::WrongPassword;
    }

    let summary = extract_error_summary(output);
    if has_any(&["missing volume"]) {
        ExtractError::MissingVolume(summary)
    } else if has_any(&[
        "cannot open the file as archive",
        "can not open the file as archive",
        "is not archive",
    ]) {
        ExtractError::UnsupportedFormat(summary)
    } else if has_any(&[
        "headers error",
        "unexpected end of data",
        "data error",
        "crc failed",
    ]) {
        ExtractError::CorruptedArchive(summary)
    } else {
        ExtractError::SevenZipFailed {
            exit_code,
            message: summary,
        }
    }
}

/// 7z 会把 `@...` 解析为 listfile、把 `*`/`?` 解析为通配符，此类路径不适合直接作为单条目过滤参数。
pub fn is_safe_7z_filter_arg(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('@') && !path.contains(['*', '?'])
}

/// 判断一行 7z 输出是否包含错误关键词（用于有界错误日志收集）。
pub fn is_error_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.starts_with("error") || ERROR_LINE_MARKERS.iter().any(|m| lower.contains(m))
}

fn extract_error_summary(output: &str) -> String {
    let error_lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| is_error_line(line))
        .take(4)
        .collect();

    if !error_lines.is_empty() {
        return error_lines.join(" | ");
    }
    output
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("未知 7z 错误")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_slt_listing() {
        let output = "\
Path = game.7z
Type = 7z
Multivolume = -
Volumes = 2

----------
Path = data
Folder = +
Attributes = D

Path = data\\script.ks
Folder = -
Encrypted = +

Path = readme.txt
Encrypted = -
";
        let listing = parse_slt_output(output);
        assert!(listing.is_multivolume);
        assert!(listing.has_encrypted_entries && listing.is_encrypted());
        assert_eq!(listing.entries.len(), 3);
        assert!(listing.entries[0].is_dir);
        assert_eq!(listing.first_encrypted_file(), Some("data\\script.ks"));
    }

    #[test]
    fn parses_progress_and_file_lines() {
        assert_eq!(
            parse_progress_line(" 42% 3 - path/to/file.txt"),
            Some((42, Some("path/to/file.txt".to_string())))
        );
        assert_eq!(parse_progress_line("100%"), Some((100, None)));
        assert_eq!(parse_progress_line("Size: 100"), None);
        assert_eq!(
            parse_extracted_file_line("- a/b.txt"),
            Some("a/b.txt".to_string())
        );
        assert_eq!(parse_extracted_file_line("-"), None);
    }

    #[test]
    fn classifies_errors() {
        assert_eq!(
            classify_seven_zip_error("ERROR: Wrong password : a.txt", Some(2)),
            ExtractError::WrongPassword
        );
        assert!(matches!(
            classify_seven_zip_error("ERROR: Missing volume : a.7z.002", Some(2)),
            ExtractError::MissingVolume(_)
        ));
        assert!(matches!(
            classify_seven_zip_error("Can not open the file as archive", Some(2)),
            ExtractError::UnsupportedFormat(_)
        ));
        assert!(matches!(
            classify_seven_zip_error("ERROR: CRC Failed : a.txt", Some(2)),
            ExtractError::CorruptedArchive(_)
        ));
        assert_eq!(
            classify_seven_zip_error("something odd\n", Some(7)),
            ExtractError::SevenZipFailed {
                exit_code: Some(7),
                message: "something odd".to_string()
            }
        );
    }
}

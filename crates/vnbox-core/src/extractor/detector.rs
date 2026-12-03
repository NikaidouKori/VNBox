use std::path::Path;

use file_format::FileFormat;
use serde::{Deserialize, Serialize};

/// 识别出的压缩包真实格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ArchiveFormat {
    SevenZip,
    Zip,
    Rar,
    Tar,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
    Lz4,
    Iso,
    Cab,
    Lzh,
    Unknown,
}

impl ArchiveFormat {
    /// 对应 7z 标准后缀名（不含点）。
    pub fn canonical_ext(self) -> Option<&'static str> {
        match self {
            Self::SevenZip => Some("7z"),
            Self::Zip => Some("zip"),
            Self::Rar => Some("rar"),
            Self::Tar => Some("tar"),
            Self::Gzip => Some("gz"),
            Self::Bzip2 => Some("bz2"),
            Self::Xz => Some("xz"),
            Self::Zstd => Some("zst"),
            Self::Lz4 => Some("lz4"),
            Self::Iso => Some("iso"),
            Self::Cab => Some("cab"),
            Self::Lzh => Some("lzh"),
            Self::Unknown => None,
        }
    }

    /// 对应 7z `-t<type>` 参数值。
    pub fn seven_zip_type(self) -> Option<&'static str> {
        match self {
            Self::SevenZip => Some("7z"),
            Self::Zip => Some("zip"),
            Self::Rar => Some("rar"),
            Self::Tar => Some("tar"),
            Self::Gzip => Some("gzip"),
            Self::Bzip2 => Some("bzip2"),
            Self::Xz => Some("xz"),
            Self::Zstd => Some("zstd"),
            Self::Lz4 => Some("lz4"),
            Self::Iso => Some("iso"),
            Self::Cab => Some("cab"),
            Self::Lzh => Some("lzh"),
            Self::Unknown => None,
        }
    }

    /// 判断给定的小写后缀名（不含点）是否与该格式匹配。
    pub fn matches_extension(self, ext_lower: &str) -> bool {
        match self {
            Self::SevenZip => ext_lower == "7z",
            Self::Zip => matches!(ext_lower, "zip" | "zipx"),
            Self::Rar => ext_lower == "rar",
            Self::Tar => ext_lower == "tar",
            Self::Gzip => matches!(ext_lower, "gz" | "gzip" | "tgz"),
            Self::Bzip2 => matches!(ext_lower, "bz2" | "bzip2" | "tbz" | "tbz2"),
            Self::Xz => matches!(ext_lower, "xz" | "txz"),
            Self::Zstd => matches!(ext_lower, "zst" | "zstd" | "tzst"),
            Self::Lz4 => matches!(ext_lower, "lz4" | "tlz4"),
            Self::Iso => matches!(ext_lower, "iso" | "udf"),
            Self::Cab => ext_lower == "cab",
            Self::Lzh => matches!(ext_lower, "lzh" | "lha"),
            Self::Unknown => false,
        }
    }

    /// 从标准后缀名推断格式。
    pub fn from_extension(ext_lower: &str) -> Option<Self> {
        match ext_lower {
            "7z" => Some(Self::SevenZip),
            "zip" | "zipx" => Some(Self::Zip),
            "rar" => Some(Self::Rar),
            "tar" => Some(Self::Tar),
            "gz" | "gzip" | "tgz" => Some(Self::Gzip),
            "bz2" | "bzip2" | "tbz" | "tbz2" => Some(Self::Bzip2),
            "xz" | "txz" => Some(Self::Xz),
            "zst" | "zstd" | "tzst" => Some(Self::Zstd),
            "lz4" | "tlz4" => Some(Self::Lz4),
            "iso" => Some(Self::Iso),
            "cab" => Some(Self::Cab),
            "lzh" | "lha" => Some(Self::Lzh),
            _ => None,
        }
    }

    /// 将 `file-format` 识别结果映射为内置 7z 支持的 `ArchiveFormat`。
    fn from_file_format(format: FileFormat) -> Option<Self> {
        match format {
            FileFormat::SevenZip => Some(Self::SevenZip),
            FileFormat::Zip => Some(Self::Zip),
            FileFormat::RoshalArchive => Some(Self::Rar),
            FileFormat::TapeArchive => Some(Self::Tar),
            FileFormat::Gzip => Some(Self::Gzip),
            FileFormat::Bzip2 => Some(Self::Bzip2),
            FileFormat::Xz => Some(Self::Xz),
            FileFormat::Zstandard => Some(Self::Zstd),
            FileFormat::Lz4 => Some(Self::Lz4),
            FileFormat::Iso9660 => Some(Self::Iso),
            FileFormat::Cabinet => Some(Self::Cab),
            FileFormat::Lha => Some(Self::Lzh),
            _ => None,
        }
    }
}

/// 这些格式底层虽然是 ZIP 容器（以 `PK\x03\x04` 开头），但不是普通待解压的压缩包。
/// 在嵌套扫描时应跳过，避免误解压文档或程序包。
pub fn is_non_archive_zip_container(ext_lower: &str) -> bool {
    matches!(
        ext_lower,
        "docx"
            | "xlsx"
            | "pptx"
            | "docm"
            | "xlsm"
            | "pptm"
            | "odt"
            | "ods"
            | "odp"
            | "epub"
            | "jar"
            | "war"
            | "ear"
            | "apk"
            | "aab"
            | "ipa"
            | "xpi"
            | "crx"
            | "vsix"
            | "nupkg"
            | "cbz"
            | "whl"
            | "love"
    )
}

/// 通过 `file-format` 读取文件魔数检测真实压缩包格式，无视文件后缀名。
pub fn detect_format_by_magic(path: &Path) -> std::io::Result<Option<ArchiveFormat>> {
    let fmt = FileFormat::from_file(path)?;
    Ok(ArchiveFormat::from_file_format(fmt))
}

/// 获取文件扩展名的小写形式（不含点）。
pub fn lowercase_extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_magic_numbers() {
        let cases: [(&[u8], Option<ArchiveFormat>); 8] = [
            (
                &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C],
                Some(ArchiveFormat::SevenZip),
            ),
            (
                &[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00],
                Some(ArchiveFormat::Rar),
            ),
            (
                &[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00],
                Some(ArchiveFormat::Rar),
            ),
            (b"PK\x03\x04rest", Some(ArchiveFormat::Zip)),
            (
                &[0x04, 0x22, 0x4D, 0x18, 0x60, 0x40],
                Some(ArchiveFormat::Lz4),
            ),
            (
                &[0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x00],
                Some(ArchiveFormat::Zstd),
            ),
            (b"MSCF....", Some(ArchiveFormat::Cab)),
            (b"plain text", None),
        ];
        for (bytes, expected) in cases {
            assert_eq!(
                ArchiveFormat::from_file_format(FileFormat::from_bytes(bytes)),
                expected
            );
        }
    }
}
